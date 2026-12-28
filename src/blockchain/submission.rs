use super::{
    confirmations::{self, Policy},
    decoder::{Direction, native_event, number, token_events},
    ingestion,
    rpc::{block_number, rpc},
};
use crate::{App, field, response, storage};
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use sea_orm::{DatabaseTransaction, TransactionTrait};
use serde_json::{Value, json};
use storage::bytes::Bytes32;
use storage::entity::{
    assets, cursor_state, pending_transfers, quotes, receiver_observations, rpc_networks,
};

pub async fn submit(
    State(app): State<App>,
    Path(token): Path<String>,
    Json(data): Json<Value>,
) -> Response {
    response(verify(&app, &token, &data).await)
}

async fn verify(app: &App, token: &str, data: &Value) -> Result<Value> {
    let order = crate::hosted::find(app, token).await?;
    submit_order(app, &order.id, data).await
}

pub async fn submit_order(app: &App, order_id: &str, data: &Value) -> Result<Value> {
    crate::limits::minute(app, &format!("submit:{order_id}"), 12).await?;
    let (chain, target) = if let Some(id) = data.get("quote") {
        let id = id.as_str().context("INVALID_INPUT")?;
        ensure!(crate::shared::valid_id(id, &["qte"]), "NOT_FOUND");
        let (quote, asset) = quotes::Entity::find_by_id(id)
            .filter(quotes::Column::OrderId.eq(order_id))
            .find_also_related(assets::Entity)
            .one(&app.db)
            .await?
            .context("NOT_FOUND")?;
        let asset = asset.context("NOT_FOUND")?;
        (asset.chain, Some((quote.address.0, asset.contract.0)))
    } else {
        (
            serde_json::from_value(data["chain_id"].clone()).context("INVALID_CHAIN")?,
            None,
        )
    };
    let tx = app.db.begin().await?;
    let result = verify_order(app, &tx, order_id, chain, target, data).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn verify_order(
    app: &App,
    db: &DatabaseTransaction,
    order: &str,
    chain: i32,
    target: Option<(alloy::primitives::Address, alloy::primitives::Address)>,
    data: &Value,
) -> Result<Value> {
    let input = field(data, "tx")?.trim();
    ensure!(input.starts_with("0x") && input.len() == 66, "INVALID_TX");
    let id: Bytes32 = input.parse().context("INVALID_TX")?;
    let hash = id.to_string();
    let network = rpc_networks::Entity::find_by_id(chain)
        .one(db)
        .await?
        .context("INVALID_CHAIN")?;
    ensure!(
        !network.disabled && !network.start_at_head,
        "NETWORK_UNAVAILABLE"
    );
    let policy = Policy::load(db, chain).await?;
    let reply = |status: &str, confirmations: i64| {
        json!({
            "status":status,
            "tx":hash,
            "chain_id":chain,
            "confirmations":confirmations,
            "confirmation_mode":policy.mode,
            "required_confirmations":(policy.mode=="confirmations").then_some(policy.depth)
        })
    };
    let receipt = rpc(app, chain, "eth_getTransactionReceipt", json!([hash])).await?;
    if receipt.is_null() {
        let tx = rpc(app, chain, "eth_getTransactionByHash", json!([hash])).await?;
        ensure!(tx["hash"] == hash, "TX_NOT_FOUND");
        return Ok(reply("pending", 0));
    }
    ensure!(
        receipt["transactionHash"] == hash && receipt["status"] == "0x1",
        "TX_FAILED"
    );
    let height = number(&receipt["blockNumber"])?;
    let block = rpc(
        app,
        chain,
        "eth_getBlockByNumber",
        json!([receipt["blockNumber"], false]),
    )
    .await?;
    ensure!(block["hash"] == receipt["blockHash"], "CHAIN_REORG");
    let observed = number(&block["timestamp"])?;
    let mut events = Vec::new();
    {
        let tx = rpc(app, chain, "eth_getTransactionByHash", json!([hash])).await?;
        ensure!(
            tx["blockHash"] == block["hash"] && tx["hash"] == hash,
            "TX_MISMATCH"
        );
        native_event(&tx, &mut events)?;
    }
    token_events(
        field(&app.networks.get(chain)?.deployment, "deployer")?,
        &receipt["logs"],
        &mut events,
    )?;
    let mut matches = ingestion::match_batch(db, chain, &events).await?;
    matches.retain(|event| {
        event.order == order
            && target.is_none_or(|pair| (event.movement.address, event.movement.contract) == pair)
            && event.movement.direction == Direction::Incoming
            && event.movement.tx == id.0
    });
    ensure!(!matches.is_empty(), "TX_MISMATCH");
    let head = block_number(app, chain).await?;
    let ready = policy.ready(app, chain, head).await.unwrap_or(0);
    let canonical = rpc(
        app,
        chain,
        "eth_getBlockByNumber",
        json!([receipt["blockNumber"], false]),
    )
    .await?;
    ensure!(
        canonical["hash"] == block["hash"] && head >= height,
        "CHAIN_REORG"
    );
    if height <= ready {
        let payments: Vec<_> = matches.iter().map(|event| &event.movement).collect();
        super::rpc::corroborate(app, chain, &block["hash"], &payments, false).await?;
        ingestion::refresh_rates(app, [order].into()).await?;
    }
    let settled = policy.lock(db, chain).await?;
    // A previous policy may already have settled this block. A stricter current
    // policy must never admit a new transfer solely because the cursor passed it.
    if height > ready && height <= settled {
        let mut review = false;
        for event in &matches {
            let existing =
                storage::entity::transfers::Entity::find_by_id((chain, id, event.movement.idx))
                    .one(db)
                    .await?;
            if let Some(observation) =
                receiver_observations::Entity::find_by_id((chain, id, event.movement.idx))
                    .one(db)
                    .await?
            {
                ensure!(observation.order_id == order, "TX_MISMATCH");
                review = true;
                continue;
            }
            let Some(transfer) = existing else {
                return Ok(reply("pending", head - height + 1));
            };
            let saved = quotes::Entity::find_by_id(transfer.quote)
                .one(db)
                .await?
                .context("NOT_FOUND")?;
            ensure!(saved.order_id == order, "TX_MISMATCH");
            review |= transfer.status == "review";
        }
        return Ok(reply(
            if review { "review" } else { "confirmed" },
            head - height + 1,
        ));
    }
    let status = if height > ready {
        let block = cursor_state::Model {
            chain,
            height,
            hash: field(&block, "hash")?.parse()?,
        };
        confirmations::stage(db, &block, &matches).await?;
        "pending"
    } else {
        let review = ingestion::apply(db, chain, height, observed, &matches).await?;
        for event in &matches {
            pending_transfers::Entity::delete_by_id((chain, id, event.movement.idx))
                .filter(pending_transfers::Column::OrderId.eq(order))
                .exec(db)
                .await?;
        }
        if review { "review" } else { "confirmed" }
    };
    Ok(reply(status, head - height + 1))
}
