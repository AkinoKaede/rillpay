use crate::{
    App, client_ip::ClientIp, field, hosted, key, payments::address_limits, response,
    storage::entity::orders,
};
use anyhow::{Context, Result, ensure};
use axum::{Json, extract::State, response::Response};
use chrono::{Duration, Utc};
use redis::AsyncCommands;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, TransactionTrait};
use serde_json::{Value, json};

const RECENTS: usize = 10;
const LIFETIME: i64 = 900;

pub async fn create(app: &App, order: &orders::Model) -> Result<Value> {
    ensure!(order.status == "open", "CLOSED");
    let session = key();
    let expires = Utc::now() + Duration::seconds(LIFETIME);
    let state = json!({"id":order.id,"credited":order.credited,"expires_at":expires});
    let _: () = app
        .auth
        .clone()
        .set_ex(
            format!("widget:{session}"),
            state.to_string(),
            LIFETIME as u64,
        )
        .await?;
    Ok(json!({"url":format!("{}/widget/deposit#{session}",app.origin),"expires_at":expires}))
}

pub async fn view(
    State(app): State<App>,
    axum::Extension(ip): axum::Extension<ClientIp>,
    Json(data): Json<Value>,
) -> Response {
    response(load(&app, &data, ip).await)
}

pub async fn submit(State(app): State<App>, Json(data): Json<Value>) -> Response {
    let result = async {
        let tx = app.db.begin().await?;
        let (order, _) = account(&app, &data, &tx).await?;
        tx.commit().await?;
        crate::blockchain::submission::submit_order(&app, &order.id, &data).await
    };
    response(result.await)
}

async fn account(
    app: &App,
    data: &Value,
    tx: &sea_orm::DatabaseTransaction,
) -> Result<(orders::Model, Value)> {
    let session = field(data, "session")?;
    let stored: Option<String> = app.auth.clone().get(format!("widget:{session}")).await?;
    let state: Value = serde_json::from_str(&stored.context("NOT_FOUND")?)?;
    let order = orders::Entity::find_by_id(field(&state, "id")?)
        .filter(orders::Column::Kind.eq("deposit"))
        .lock_shared()
        .one(tx)
        .await?
        .context("NOT_FOUND")?;
    crate::payments::orders::require_enabled(tx, &order.application_id).await?;
    ensure!(order.status == "open", "CLOSED");
    Ok((order, state))
}

async fn load(app: &App, data: &Value, ip: ClientIp) -> Result<Value> {
    let tx = app.db.begin().await?;
    let (order, state) = account(app, data, &tx).await?;
    let mut pending = crate::blockchain::confirmations::pending(&tx, &order.id).await?;
    pending.truncate(RECENTS);
    let recent = crate::payments::history::recent(&tx, &order, RECENTS - pending.len()).await?;
    tx.commit().await?;
    let assets = hosted::options(app, &order).await?;
    let chosen = match data["asset"].as_str() {
        Some(id) => Some(
            assets
                .iter()
                .find(|a| a.id == id)
                .context("ASSET_DISABLED")?,
        ),
        None if assets.len() == 1 => assets.first(),
        None => None,
    };
    let quote = if let Some(asset) = chosen {
        let assigned = json!(
            hosted::assign(app, &order, asset, hosted::slot(data)?, Some(&ip.network())).await?
        );
        json!({"asset":asset.id,"address":assigned["address"],"minimum":assigned["minimum"],
               "accumulated":assigned["accumulated"],"remaining":assigned["remaining"],"rate":assigned["rate"]})
    } else {
        Value::Null
    };
    let rows = address_limits::slots(&app.db, &order.id).await?;
    let next = address_limits::next_time(&rows).filter(|time| *time > Utc::now());
    let slots: Vec<_> = rows
        .iter()
        .map(|row| json!({"slot":row.slot,"address":row.address}))
        .collect();
    Ok(json!({
        "slots":slots,"next_address_at":next,"address_limit":address_limits::maximum(&order.kind),
        "recent_transactions": recent,
        "credited_total":order.credited.normalized().to_plain_string(),
        "assets":assets.iter().map(|a|json!({"id":a.id,"chain":a.chain,"symbol":a.symbol,"contract":a.contract})).collect::<Vec<_>>(),
        "quote":quote,"currency":order.fiat,"expires_at":state["expires_at"],
        "credited":json!(order.credited) != state["credited"],"confirming":!pending.is_empty(),
        "pending_transactions":pending
    }))
}
