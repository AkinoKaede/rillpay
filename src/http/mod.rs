mod addresses;
pub mod admin;
pub mod applications;
pub mod client_ip;
mod dashboard;
pub mod documents;
mod monitoring;
mod overview;
pub mod realtime;
#[cfg(feature = "embed-web")]
mod web;
mod widget;
use crate::{App, auth, blockchain, hosted, payments};
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use tower_http::trace::TraceLayer;
pub fn response(result: Result<Value>) -> Response {
    match result {
        Ok(data) => Json(data).into_response(),
        Err(err) => {
            if let Some(limit) = err.downcast_ref::<crate::limits::Limited>() {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", limit.seconds.to_string())],
                    Json(json!({"error":limit.code})),
                )
                    .into_response();
            }
            let msg = err.to_string();
            let (status, reason) = match msg.as_str() {
                "UNAUTHORIZED" | "LOGIN_FAILED" | "TOTP_REQUIRED" => {
                    (StatusCode::UNAUTHORIZED, msg.as_str())
                }
                "FORBIDDEN" | "IP_NOT_ALLOWED" | "APPLICATION_DISABLED" => {
                    (StatusCode::FORBIDDEN, msg.as_str())
                }
                "NOT_FOUND" => (StatusCode::NOT_FOUND, "NOT_FOUND"),
                // Temporary conditions: the same request can succeed later.
                "RPC_DISAGREEMENT" => (StatusCode::SERVICE_UNAVAILABLE, "RPC_ERROR"),
                "RATE_UNAVAILABLE"
                | "NETWORK_UNAVAILABLE"
                | "NO_HEALTHY_RPC"
                | "RPC_ERROR"
                | "CHAIN_REORG" => (StatusCode::SERVICE_UNAVAILABLE, msg.as_str()),
                "LIMITER_UNAVAILABLE" => {
                    tracing::error!(error = ?err, "Rate limiter unavailable");
                    (StatusCode::SERVICE_UNAVAILABLE, "LIMITER_UNAVAILABLE")
                }
                "CONFLICT" => (StatusCode::CONFLICT, "CONFLICT"),
                _ if msg.chars().all(|c| c.is_ascii_uppercase() || c == '_') => {
                    (StatusCode::BAD_REQUEST, msg.as_str())
                }
                _ => {
                    tracing::error!(error=%err,"Request failed");
                    (StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR")
                }
            };
            (status, Json(json!({"error":reason}))).into_response()
        }
    }
}
async fn guarded(
    State(app): State<App>,
    headers: HeaderMap,
    Path(action): Path<String>,
    axum::Extension(ip): axum::Extension<client_ip::ClientIp>,
    Json(data): Json<Value>,
) -> Response {
    let result = async {
        ensure!(
            headers.get("origin").and_then(|v| v.to_str().ok()) == Some(app.origin.as_str()),
            "FORBIDDEN"
        );
        if action.starts_with("auth-") {
            return auth::handle(&app, &headers, &action, &data, ip.0).await;
        }
        let user = auth::user(&app, &headers).await?;
        admin::admin(&app, &user, &action, &data).await
    }
    .await;
    auth::respond(result)
}
async fn checkout(
    State(app): State<App>,
    Path(token): Path<String>,
    axum::Extension(ip): axum::Extension<client_ip::ClientIp>,
    Json(data): Json<Value>,
) -> Response {
    response(hosted::checkout(&app, &token, &data, ip).await)
}
/// Settled transfers of one checkout, newest first.
async fn history(
    State(app): State<App>,
    Path(token): Path<String>,
    Json(data): Json<Value>,
) -> Response {
    let result = async {
        let order = hosted::find(&app, &token).await?;
        let page = payments::history::page(&app.db, &order, data["cursor"].as_str()).await?;
        Ok(json!(page))
    };
    response(result.await)
}
pub fn router(app: App, metrics: metrics_exporter_prometheus::PrometheusHandle) -> Router {
    let router = Router::new()
        .merge(monitoring::routes())
        .route(
            "/api/admin/v1/events/{application_id}",
            get(realtime::application),
        )
        .route("/api/admin/v1/{action}", post(guarded))
        .route("/api/widget/v1/deposit", post(widget::view))
        .route("/api/widget/v1/deposit/transactions", post(widget::submit))
        .route("/api/checkout/v1/{token}", post(checkout))
        .route("/api/checkout/v1/{token}/events", get(realtime::checkout))
        .route("/api/checkout/v1/{token}/history", post(history))
        .route(
            "/api/checkout/v1/{token}/transactions",
            post(blockchain::submission::submit),
        )
        .route(
            "/api/v1/{operation}",
            post(applications::api).get(applications::catalog),
        )
        .route("/api/v1/orders/{id}", get(applications::order))
        .route(
            "/api/v1/orders/{id}/transactions",
            get(applications::transactions),
        )
        .route("/openapi/v1.json", get(documents::schema))
        .route("/docs/v1", get(documents::reference))
        .route_layer(axum::middleware::from_fn_with_state(
            app.clone(),
            client_ip::admit,
        ))
        .route("/health", get(|| async { "ok" }))
        .route("/metrics", get(move || async move { metrics.render() }));
    #[cfg(feature = "embed-web")]
    let router = router.merge(web::router());
    router
        .layer(tower::limit::GlobalConcurrencyLimitLayer::new(64))
        .layer(axum::extract::DefaultBodyLimit::max(65536))
        .layer(axum::middleware::from_fn(
            |request: axum::extract::Request, next: axum::middleware::Next| async move {
                let private = request.uri().path().starts_with("/api/");
                let mut response = next.run(request).await;
                if private {
                    response.headers_mut().insert(
                        axum::http::header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static("no-store"),
                    );
                }
                response
            },
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(app)
}
