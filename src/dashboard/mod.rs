pub mod api;

use crate::db::Db;
use axum::{
    routing::{get, post},
    Router,
};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;
use tower_http::trace::TraceLayer;

#[derive(Clone)]
pub struct DashboardState {
    pub db: Db,
    pub started_at: Instant,
}

pub fn build_router(state: Arc<DashboardState>) -> Router {
    Router::new()
        .route("/", get(api::index_html))
        .route("/admin/errors", get(api::index_html))
        .route("/healthz", get(api::healthz))
        .route("/api/stats/overview", get(api::stats_overview))
        .route("/api/stats/timeseries", get(api::stats_timeseries))
        .route("/api/stats/breakdown", get(api::stats_breakdown))
        .route("/api/stats/recent", get(api::stats_recent))
        .route("/api/stats/user/{user_id}", get(api::stats_user_detail))
        .route("/api/admin/errors", get(api::admin_errors))
        .route("/api/admin/errors/clear", post(api::admin_clear_errors))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

pub async fn serve(bind: SocketAddr, state: Arc<DashboardState>) -> anyhow::Result<()> {
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(addr = %bind, "Token consumption dashboard listening");
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::KeyCipher;
    use crate::db::NewUsageRecord;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn dashboard_routes_return_expected_payloads() {
        let db = Db::connect("sqlite::memory:", KeyCipher::new([1u8; 32]))
            .await
            .unwrap();
        db.upsert_user(7, Some("seneca"), "Seneca").await.unwrap();
        db.upsert_chat(-99, "group", Some("Stoa"), 100).await.unwrap();
        db.record_usage(&NewUsageRecord {
            telegram_user_id: 7,
            telegram_chat_id: -99,
            command: "/verdict".into(),
            provider: "gemini".into(),
            model: "gemini-2.5-flash".into(),
            persona: "aurelius".into(),
            prompt_tokens: 400,
            completion_tokens: 150,
            total_tokens: 550,
            estimated_cost_usd: 0.0005,
            latency_ms: 610,
            status: "ok".into(),
            error_code: None,
        })
        .await
        .unwrap();

        let state = Arc::new(DashboardState {
            db,
            started_at: Instant::now(),
        });
        let app = build_router(state);

        // /healthz
        let res = app
            .clone()
            .oneshot(Request::builder().uri("/healthz").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // / (HTML UI)
        let res = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert!(std::str::from_utf8(&body).unwrap().contains("Cicerone"));

        // /api/stats/overview
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/stats/overview?range=24h")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["total_tokens"], 550);
        assert_eq!(json["active_users"], 1);

        // /api/stats/breakdown?by=user
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/stats/breakdown?by=user&range=7d")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let rows: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(rows[0]["label"], "Seneca");

        // /api/stats/user/7
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/stats/user/7")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        let detail: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(detail["all_time"]["total_tokens"], 550);

        // /api/admin/errors
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/api/admin/errors?limit=20")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
}
