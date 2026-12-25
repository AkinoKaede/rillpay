use super::{
    decoder::{Direction, number},
    ingestion::Matched,
    rpc::scan_rpc,
};
use crate::{
    App, field, networks,
    storage::{
        bytes::{Address, Bytes32},
        entity::{
            assets, confirmation_policies as policies, cursor_state, orders,
            pending_transfers as pending_rows, receiver_observations, transfers,
        },
    },
};
use anyhow::{Context, Result, ensure};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, QueryTrait, Set,
    sea_query::{Expr, Func, OnConflict, Query},
};
use serde_json::{Value, json};
use sonic_rs::JsonValueTrait;

pub async fn seed(db: &impl ConnectionTrait) -> Result<()> {
    let rows = networks::CATALOG
        .iter()
        .map(|network| policies::ActiveModel {
            chain: Set(network.chain_id),
            mode: Set(network.default_confirmation_mode.clone()),
            depth: Set(network.default_confirmations),
            ..Default::default()
        });
    policies::Entity::insert_many(rows)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(db)
        .await?;
    Ok(())
}

pub async fn configure(tx: &DatabaseTransaction, chain: i32, data: &Value) -> Result<u64> {
    let mode = field(data, "mode")?;
    ensure!(
        matches!(mode, "confirmations" | "safe" | "finalized"),
        "INVALID_INPUT"
    );
    let depth = data["depth"].as_i64().context("INVALID_INPUT")?;
    ensure!((1..=100_000).contains(&depth), "INVALID_INPUT");
    Ok(policies::Entity::update_many()
        .filter(policies::Column::Chain.eq(chain))
        .col_expr(policies::Column::Mode, Expr::value(mode))
        .col_expr(policies::Column::Depth, Expr::value(depth as i32))
        .exec(tx)
        .await?
        .rows_affected)
}

/// Networks that can take payments, with their confirmation policies.
pub async fn catalog(app: &App) -> Result<Vec<Value>> {
    let mut catalog = Vec::new();
    for policy in policies::Entity::find()
        .order_by_asc(policies::Column::Chain)
        .all(&app.db)
        .await?
        .into_iter()
        .filter(|policy| app.networks.contains(policy.chain))
    {
        let Some(network) = networks::catalog_entry(policy.chain) else {
            continue;
        };
        let mut entry = json!(network);
        entry["confirmation_mode"] = json!(policy.mode);
        entry["required_confirmations"] =
            json!((policy.mode == "confirmations").then_some(policy.depth));
        catalog.push(entry);
    }
    Ok(catalog)
}

pub struct Policy {
    pub mode: String,
    pub depth: i32,
    pub seen: Option<cursor_state::Model>,
    pub pending: bool,
}

fn confirmed_height(head: i64, depth: i32) -> i64 {
    (head - i64::from(depth) + 1).max(0)
}

impl Policy {
    pub async fn load(db: &impl ConnectionTrait, chain: i32) -> Result<Self> {
        let pending = pending_rows::Entity::find()
            .select_only()
            .column(pending_rows::Column::Idx)
            .filter(pending_rows::Column::Chain.eq(chain))
            .into_query();
        let (mode, depth, height, hash, pending) = policies::Entity::find_by_id(chain)
            .select_only()
            .column(policies::Column::Mode)
            .column(policies::Column::Depth)
            .column(policies::Column::Seen)
            .column(policies::Column::SeenHash)
            .column_as(Expr::exists(pending), "pending")
            .into_tuple::<(String, i32, i64, Option<Bytes32>, bool)>()
            .one(db)
            .await?
            .context("INVALID_CHAIN")?;
        Ok(Self {
            mode,
            depth,
            seen: hash.map(|hash| cursor_state::Model {
                chain,
                height,
                hash,
            }),
            pending,
        })
    }

    pub async fn ready(&self, app: &App, chain: i32, head: i64) -> Result<i64> {
        Ok(self.ready_with_header(app, chain, head, None).await?.0)
    }

    // The scanner can use this same numbered response for its canonical
    // hash check. Tagged finality still needs a fresh sample on every poll.
    pub(crate) async fn ready_with_header(
        &self,
        app: &App,
        chain: i32,
        head: i64,
        settled: Option<i64>,
    ) -> Result<(i64, Option<sonic_rs::Value>)> {
        if self.mode == "confirmations" {
            return Ok((confirmed_height(head, self.depth), None));
        }
        let block = scan_rpc(
            app,
            chain,
            "eth_getBlockByNumber",
            json!([self.mode, false]),
        )
        .await?;
        let height = number(&block["number"])?;
        ensure!(height >= 0 && block["hash"].is_str(), "RPC_ERROR");
        // The tagged height can move independently of the head. A repeated
        // boundary cannot release new funds, so it needs no numbered read.
        if settled.is_some_and(|cursor| height.min(head) <= cursor) {
            return Ok((height.min(head), None));
        }
        let canonical = scan_rpc(
            app,
            chain,
            "eth_getBlockByNumber",
            json!([block["number"], false]),
        )
        .await?;
        ensure!(canonical["hash"] == block["hash"], "CHAIN_REORG");
        // Networks with instant finality can finalize a block after the head was read.
        Ok((height.min(head), Some(canonical)))
    }

    // Serialize manual verification and the two scan passes against policy edits.
    pub async fn lock(&self, tx: &DatabaseTransaction, chain: i32) -> Result<i64> {
        let policy = policies::Entity::find_by_id(chain)
            .lock_exclusive()
            .one(tx)
            .await?
            .context("INVALID_CHAIN")?;
        ensure!(
            policy.mode == self.mode && policy.depth == self.depth,
            "CONFLICT"
        );
        Ok(cursor_state::Entity::find_by_id(chain)
            .one(tx)
            .await?
            .map_or(0, |cursor| cursor.height))
    }
}

pub async fn stage(
    tx: &DatabaseTransaction,
    block: &cursor_state::Model,
    matches: &[Matched],
) -> Result<()> {
    use crate::payments::receivers::{asset_for, find_quote};
    use pending_rows::Column as P;
    for event in matches {
        let m = &event.movement;
        let key = (block.chain, Bytes32(m.tx), m.idx);
        if transfers::Entity::find_by_id(key).one(tx).await?.is_some()
            || receiver_observations::Entity::find_by_id(key)
                .one(tx)
                .await?
                .is_some()
        {
            continue;
        }
        let asset = asset_for(tx, block.chain, m.contract).await?;
        let quote = match &asset {
            Some(asset) => find_quote(tx, Address(m.address), &asset.id)
                .await?
                .map(|q| q.id),
            None => None,
        };
        let amount = bigdecimal::BigDecimal::new(
            m.units.to_string().parse()?,
            asset.as_ref().map_or(0, |a| i64::from(a.decimals)),
        );
        let changed = pending_rows::Entity::insert(pending_rows::ActiveModel {
            chain: Set(block.chain),
            tx: Set(key.1),
            idx: Set(m.idx),
            block: Set(block.height),
            block_hash: Set(block.hash),
            order_id: Set(event.order.clone()),
            quote: Set(quote),
            movement: Set(json!(m)),
            amount: Set(amount),
            incoming: Set(m.direction == Direction::Incoming),
        })
        .on_conflict(
            OnConflict::columns([P::Chain, P::Tx, P::Idx])
                .update_columns([
                    P::Block,
                    P::BlockHash,
                    P::OrderId,
                    P::Quote,
                    P::Movement,
                    P::Amount,
                    P::Incoming,
                ])
                .action_and_where(P::BlockHash.ne(block.hash))
                .to_owned(),
        )
        .exec_without_returning(tx)
        .await?;
        if changed > 0 {
            let order = orders::Entity::find_by_id(&event.order)
                .one(tx)
                .await?
                .context("NOT_FOUND")?;
            let notify = Func::cust("pg_notify")
                .arg(Expr::val("rillpay_changes"))
                .arg(Expr::val(
                    json!([order.application_id, order.id]).to_string(),
                ));
            tx.query_one(&Query::select().expr(notify).to_owned())
                .await?;
        }
    }
    Ok(())
}

pub async fn pending(db: &impl ConnectionTrait, order: &str) -> Result<Vec<Value>> {
    use pending_rows::Column as P;
    let rows = pending_rows::Entity::find()
        .filter(P::OrderId.eq(order))
        .filter(P::Incoming.eq(true))
        .order_by_asc(P::Chain)
        .order_by_asc(P::Block)
        .order_by_asc(P::Tx)
        .order_by_asc(P::Idx)
        .all(db)
        .await?;
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let chains: std::collections::HashSet<_> = rows.iter().map(|row| row.chain).collect();
    let policies = policies::Entity::find()
        .filter(policies::Column::Chain.is_in(chains.iter().copied()))
        .all(db)
        .await?;
    let assets: std::collections::HashMap<_, _> = assets::Entity::find()
        .filter(assets::Column::Chain.is_in(chains))
        .all(db)
        .await?
        .into_iter()
        .map(|a| ((a.chain, a.contract), a))
        .collect();
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let p = policies
            .iter()
            .find(|p| p.chain == row.chain)
            .context("INVALID_CHAIN")?;
        let movement: super::decoder::Movement = serde_json::from_value(row.movement)?;
        let asset = assets.get(&(row.chain, Address(movement.contract)));
        let token = asset.as_ref().map_or("UNKNOWN", |a| a.symbol.as_str());
        let amount = bigdecimal::BigDecimal::new(
            movement.units.to_string().parse()?,
            asset.as_ref().map_or(0, |a| i64::from(a.decimals)),
        );
        result.push(json!({
            "chain_id":row.chain, "tx":row.tx, "log_index":row.idx, "block":row.block,
            "amount":amount.normalized().to_plain_string(), "token":token,
            "address":Address(movement.address), "contract":Address(movement.contract),
            "confirmation_mode":p.mode, "confirmations":(p.seen-row.block+1).max(1),
            "required_confirmations":(p.mode=="confirmations").then_some(p.depth)
        }));
    }
    Ok(result)
}

// The first direct payment can settle while another payment to the same
// address is still pending. Link those rows before exposing a sweep balance.
pub async fn bind_pending(
    db: &DatabaseTransaction,
    quote: &crate::storage::entity::quotes::Model,
    asset: &assets::Model,
) -> Result<()> {
    use pending_rows::Column as P;
    let rows = pending_rows::Entity::find()
        .filter(P::OrderId.eq(&quote.order_id))
        .filter(P::Chain.eq(asset.chain))
        .filter(P::Quote.is_null())
        .all(db)
        .await?;
    for row in rows {
        let movement: super::decoder::Movement = serde_json::from_value(row.movement)?;
        if movement.address == quote.address.0 && movement.contract == asset.contract.0 {
            pending_rows::Entity::update(pending_rows::ActiveModel {
                chain: Set(row.chain),
                tx: Set(row.tx),
                idx: Set(row.idx),
                quote: Set(Some(quote.id.clone())),
                ..Default::default()
            })
            .exec_without_returning(db)
            .await?;
        }
    }
    Ok(())
}

// Reconcile manually verified receipts with the canonical block atomically.
pub async fn take(
    tx: &DatabaseTransaction,
    block: &cursor_state::Model,
    matches: &mut Vec<Matched>,
) -> Result<()> {
    use pending_rows::Column as P;
    let rows = pending_rows::Entity::delete_many()
        .filter(P::Chain.eq(block.chain))
        .filter(P::Block.eq(block.height))
        .exec_with_returning(tx)
        .await?;
    for row in rows {
        if row.block_hash != block.hash {
            continue;
        }
        let movement: super::decoder::Movement = serde_json::from_value(row.movement)?;
        if matches
            .iter()
            .any(|e| e.movement.tx == movement.tx && e.movement.idx == movement.idx)
        {
            continue;
        }
        matches.push(Matched {
            movement,
            order: row.order_id,
        });
    }
    matches.sort_by_key(|e| (e.movement.position, e.movement.idx));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inclusion_counts_as_one_confirmation() {
        assert_eq!(confirmed_height(9, 12), 0);
        assert_eq!(confirmed_height(100, 1), 100);
        assert_eq!(confirmed_height(110, 12), 99);
        assert_eq!(confirmed_height(111, 12), 100);
    }
}
