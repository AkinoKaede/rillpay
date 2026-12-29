use super::{admin, client_ip, response};
use crate::{App, ErrorCode, auth, storage::entity::rpc_nodes};
use anyhow::{Context, bail, ensure};
use axum::{
    Extension, Json, Router,
    extract::{MatchedPath, Path, Query, State},
    http::{HeaderMap, Method},
    response::Response,
    routing::{get, patch, post},
};
use sea_orm::EntityTrait;
use serde_json::{Value, json};

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/admin/v1/dashboard/{section}", get(dashboard))
        .route("/api/admin/v1/sweeps/wallets", get(wallets))
        .route("/api/admin/v1/sweeps/wallets/{chain}/balance", get(balance))
        .route("/api/admin/v1/networks", get(networks))
        .route("/api/admin/v1/networks/{chain}", patch(network))
        .route("/api/admin/v1/rpc/nodes", get(nodes).post(create))
        .route("/api/admin/v1/rpc/nodes/{id}", patch(change).delete(change))
        .route("/api/admin/v1/rpc/nodes/{id}/test", post(change))
}

async fn dashboard(
    State(app): State<App>,
    headers: HeaderMap,
    Extension(ip): Extension<client_ip::ClientIp>,
    Path(section): Path<String>,
    Query(params): Query<Value>,
) -> Response {
    response(
        async {
            ensure!(
                matches!(section.as_str(), "overview" | "trends" | "distribution"),
                "NOT_FOUND"
            );
            let user = auth::authenticate(&app, &headers, Some(ip.0)).await?;
            let mut value = admin::admin(&app, &user, "dashboard", &params).await?;
            match section.as_str() {
                "overview" => Ok(value),
                "trends" => Ok(value["series"].take()),
                "distribution" => Ok(value["distribution"].take()),
                _ => bail!("NOT_FOUND"),
            }
        }
        .await,
    )
}

async fn wallets(
    State(app): State<App>,
    headers: HeaderMap,
    Extension(ip): Extension<client_ip::ClientIp>,
) -> Response {
    response(
        async {
            let user = auth::authenticate(&app, &headers, Some(ip.0)).await?;
            admin::admin(&app, &user, "gas-wallets", &json!({})).await
        }
        .await,
    )
}

async fn balance(
    State(app): State<App>,
    headers: HeaderMap,
    Extension(ip): Extension<client_ip::ClientIp>,
    Path(chain): Path<i32>,
) -> Response {
    response(
        async {
            let user = auth::authenticate(&app, &headers, Some(ip.0)).await?;
            let rows = admin::admin(&app, &user, "gas-wallets", &json!({})).await?;
            rows.as_array()
                .and_then(|rows| rows.iter().find(|n| n["chain"] == chain))
                .cloned()
                .context("NOT_FOUND")
        }
        .await,
    )
}

async fn nodes(
    State(app): State<App>,
    headers: HeaderMap,
    Extension(ip): Extension<client_ip::ClientIp>,
) -> Response {
    response(
        async {
            let user = auth::authenticate(&app, &headers, Some(ip.0)).await?;
            admin::admin(&app, &user, "rpc-nodes", &json!({})).await
        }
        .await,
    )
}

async fn networks(
    State(app): State<App>,
    headers: HeaderMap,
    Extension(ip): Extension<client_ip::ClientIp>,
) -> Response {
    response(
        async {
            let user = auth::authenticate(&app, &headers, Some(ip.0)).await?;
            admin::admin(&app, &user, "rpc-networks", &json!({})).await
        }
        .await,
    )
}

async fn network(
    State(app): State<App>,
    headers: HeaderMap,
    Extension(ip): Extension<client_ip::ClientIp>,
    Path(chain): Path<i32>,
    Json(mut data): Json<Value>,
) -> Response {
    response(
        async {
            trusted(&app, &headers)?;
            let fields = data.as_object_mut().context("INVALID_INPUT")?;
            ensure!(
                fields.keys().all(|key| matches!(
                    key.as_str(),
                    "accepting" | "disabled" | "display_name" | "poll_interval_ms"
                )),
                "INVALID_INPUT"
            );
            fields.insert("chain".into(), json!(chain));
            let user = auth::authenticate(&app, &headers, Some(ip.0)).await?;
            admin::admin(&app, &user, "rpc-network", &data).await
        }
        .await,
    )
}

fn trusted(app: &App, headers: &HeaderMap) -> anyhow::Result<()> {
    if auth::api_keys::bearer_token(headers).is_some() {
        return Ok(());
    }
    ensure!(
        headers.get("origin").and_then(|h| h.to_str().ok()) == Some(app.origin.as_str()),
        "FORBIDDEN"
    );
    Ok(())
}

async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    Extension(ip): Extension<client_ip::ClientIp>,
    Json(mut data): Json<Value>,
) -> Response {
    response(
        async {
            trusted(&app, &headers)?;
            ensure!(
                data.is_object() && data.get("id").is_none(),
                "INVALID_INPUT"
            );
            let user = auth::authenticate(&app, &headers, Some(ip.0)).await?;
            if data.get("urls").is_none() {
                data["urls"] = data["url"].take();
            }
            admin::admin(&app, &user, "rpc-save", &data).await
        }
        .await,
    )
}

async fn change(
    State(app): State<App>,
    headers: HeaderMap,
    Extension(ip): Extension<client_ip::ClientIp>,
    Path(id): Path<i32>,
    method: Method,
    path: MatchedPath,
    body: Option<Json<Value>>,
) -> Response {
    response(
        async {
            trusted(&app, &headers)?;
            let user = auth::authenticate(&app, &headers, Some(ip.0)).await?;
            ensure!(user.can("networks", "write"), ErrorCode::Forbidden);
            let node = rpc_nodes::Entity::find_by_id(id)
                .one(&app.db)
                .await?
                .filter(|n| !n.removed)
                .context("NOT_FOUND")?;
            let mut data = json!({"chain":node.chain,"ids":[id]});
            let action = if path.as_str().ends_with("/test") {
                "rpc-test"
            } else if method == Method::DELETE {
                "rpc-remove"
            } else {
                let params = body.context("INVALID_INPUT")?.0;
                let fields = params.as_object().context("INVALID_INPUT")?;
                if let Some(enabled) = fields.get("enabled") {
                    ensure!(fields.len() == 1, "INVALID_INPUT");
                    data["enabled"] = enabled.clone();
                    "rpc-toggle"
                } else {
                    data = json!({"id":id,"chain":node.chain,"urls":node.url,"weight":node.weight,
                    "pinned":node.pinned,"provider":node.provider,"purpose":node.purpose});
                    for (key, value) in fields {
                        ensure!(
                            matches!(
                                key.as_str(),
                                "weight"
                                    | "pinned"
                                    | "provider"
                                    | "purpose"
                                    | "role"
                                    | "key"
                                    | "clear_key"
                            ),
                            "INVALID_INPUT"
                        );
                        data[key] = value.clone();
                    }
                    if fields.len() == 1 && fields.contains_key("role") {
                        "rpc-role"
                    } else {
                        "rpc-save"
                    }
                }
            };
            admin::admin(&app, &user, action, &data).await
        }
        .await,
    )
}
