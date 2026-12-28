use super::decoder::Movement;
use crate::{
    App, ledger, pricing,
    storage::{
        bytes::Address,
        entity::{assets, orders, receivers},
    },
};
use anyhow::{Context, Result};
use futures_util::{StreamExt, stream};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter, QuerySelect,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    time::Duration,
};

pub struct Matched {
    pub movement: Movement,
    pub order: String,
}

// The destination owns the transfer. Ignore tokens absent from the catalog so
// unsolicited spam contracts never enter pending state, review queues or webhooks.
// Keep every matched event in block/log order, even if several movements in one
// transaction target the same receiver.
pub async fn match_batch(
    db: &impl ConnectionTrait,
    chain: i32,
    batch: &[Movement],
) -> Result<Vec<Matched>> {
    if batch.is_empty() {
        return Ok(Vec::new());
    }
    let owners: HashMap<_, _> = receivers::Entity::find()
        .select_only()
        .columns([receivers::Column::Address, receivers::Column::OrderId])
        .filter(receivers::Column::Address.is_in(batch.iter().map(|m| Address(m.address))))
        .into_tuple::<(Address, String)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    if owners.is_empty() {
        return Ok(Vec::new());
    }
    let contracts: HashSet<_> = batch
        .iter()
        .filter(|movement| owners.contains_key(&Address(movement.address)))
        .map(|movement| Address(movement.contract))
        .collect();
    let known: HashSet<_> = assets::Entity::find()
        .select_only()
        .column(assets::Column::Contract)
        .filter(assets::Column::Chain.eq(chain))
        .filter(assets::Column::Contract.is_in(contracts))
        .into_tuple::<Address>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    Ok(batch
        .iter()
        .filter_map(|movement| {
            let order = owners.get(&Address(movement.address))?;
            if !known.contains(&Address(movement.contract)) {
                return None;
            }
            Some(Matched {
                movement: movement.clone(),
                order: order.clone(),
            })
        })
        .collect())
}

// Refresh each payment and converted deposit currency once per batch, before taking the chain lock.
pub async fn refresh_rates(app: &App, ids: BTreeSet<&str>) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let currencies: Vec<String> = orders::Entity::find()
        .select_only()
        .column(orders::Column::Fiat)
        .distinct()
        .filter(orders::Column::Id.is_in(ids))
        .filter(
            sea_orm::Condition::any()
                .add(orders::Column::Kind.eq("payment"))
                .add(orders::Column::Mixed.eq(true)),
        )
        .into_tuple()
        .all(&app.db)
        .await?;
    stream::iter(currencies)
        .for_each_concurrent(4, |currency| async move {
            let refresh = pricing::refresh_stale(app, &currency);
            let error = match tokio::time::timeout(Duration::from_secs(5), refresh).await {
                Ok(Ok(())) => return,
                Ok(Err(error)) => error.to_string(),
                Err(_) => "TIMEOUT".into(),
            };
            tracing::warn!(currency, error, "Settlement rate refresh failed");
        })
        .await;
    Ok(())
}

// Both the scanner and explicit receipt verification use the caller's transaction.
pub async fn apply(
    tx: &DatabaseTransaction,
    chain: i32,
    height: i64,
    time: i64,
    events: &[Matched],
) -> Result<bool> {
    let observed = chrono::DateTime::from_timestamp(time, 0)
        .context("INVALID_TIMESTAMP")?
        .fixed_offset();
    // Minimum edits update the asset before scanning affected orders. Keep the
    // catalog stable through commit, including when this creates the first quote.
    if !events.is_empty() {
        tx.execute_unprepared("LOCK TABLE assets IN SHARE MODE")
            .await?;
    }
    // Stable lock order across chains, preserving the original sequence within an order.
    let mut ordered: Vec<_> = events.iter().collect();
    ordered.sort_by_key(|e| &e.order);
    let mut review = false;
    for event in ordered {
        review |= ledger::post(tx, chain, height, observed, event).await?;
    }
    Ok(review)
}
