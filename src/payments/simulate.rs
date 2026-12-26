use crate::{
    App,
    chain::{self, transferCall},
    field, rates,
    storage::entity::{assets, orders, quotes},
};
use alloy::{
    primitives::{Address, U256, hex},
    sol_types::SolCall,
};
use anyhow::{Context, Result, ensure};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde_json::{Value, json};

/// Send a simulated customer transfer on a local Anvil network for an existing quote.
pub async fn simulate(app: &App, application_id: &str, d: &Value) -> Result<Value> {
    ensure!(!app.networks.live, "NOT_FOUND");
    let (quote, asset) = quotes::Entity::find_by_id(field(d, "id")?)
        .inner_join(orders::Entity)
        .filter(orders::Column::ApplicationId.eq(application_id))
        .find_also_related(assets::Entity)
        .one(&app.db)
        .await?
        .context("NOT_FOUND")?;
    let asset = asset.context("NOT_FOUND")?;
    let amount = rates::decimal(field(d, "amount")?, false)?;
    let decimals = asset.decimals as usize;
    ensure!(
        amount
            .split_once('.')
            .is_none_or(|(_, frac)| frac.len() <= decimals),
        "INVALID_PRECISION"
    );
    let units: U256 = alloy::primitives::utils::parse_units(amount, decimals as u8)?.into();
    let to = quote.address.0;
    let token = asset.contract.0;
    let mut tx = if token == Address::ZERO {
        json!({"to":to,"value":units})
    } else {
        json!({"to":token,"data":hex::encode_prefixed(transferCall{to,amount:units}.abi_encode())})
    };
    tx["from"] = app.networks.get(asset.chain)?.deployment["payer"].clone();
    chain::send_local_tx(app, asset.chain, tx).await
}
