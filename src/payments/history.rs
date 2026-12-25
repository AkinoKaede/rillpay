//! Settled transfers of one order, newest first.

use crate::{
    events::Receipt,
    http::documents::{ReviewReason, SettledStatus},
    payments::settlement::Outcome,
    storage::{
        bytes::{Address, Bytes32},
        entity::{domain_events, orders, transfers},
    },
};
use anyhow::{Context, Result};
use bigdecimal::BigDecimal;
use chrono::{DateTime, Utc};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use serde::Serialize;

const PAGE: usize = 20;
const CREDITED: &str = "deposit.credited";

/// A transfer that finished confirming.
#[derive(Serialize, utoipa::ToSchema)]
pub struct Transaction {
    /// `confirmed`: counted toward the order. `review`: received, but not counted.
    #[schema(value_type = SettledStatus)]
    pub status: &'static str,
    /// Confirmed payment transfer still below its address, chain and token minimum.
    pub accumulating: bool,
    #[schema(example = 8453)]
    chain_id: i32,
    #[schema(example = "0x5c504ed432cb51138bcf09aa5e8a410dd4a1e204ef84bfed1be16dfba1b22060")]
    tx: String,
    /// Index of the event log, or -1 for a native transfer.
    #[schema(example = 4)]
    log_index: i32,
    #[schema(example = 21_500_000)]
    block: i64,
    /// Address that received the transfer.
    #[schema(value_type = String, example = "0x3f5CE5FBFe3E9af3971dD833D26bA9b5C936f0bE")]
    address: Address,
    /// Token contract. The zero address stands for the native token.
    #[schema(value_type = String, example = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913")]
    contract: Address,
    /// Token symbol, or null for a token that is not in your assets.
    #[schema(required, example = "USDC")]
    token: Option<String>,
    /// Amount in `token`, or null when the decimals are not known.
    #[schema(required, example = "6")]
    amount: Option<String>,
    /// Value in the currency of the order, or null when it was not priced.
    #[schema(required, example = "6")]
    value: Option<String>,
    /// Credit that includes this deposit. Null while it waits for the minimum,
    /// for transfers in review, and for payments.
    #[schema(required, example = "crd_6YbmQ8sE3fJz9LvR2tXn7WaC")]
    credit_id: Option<String>,
    /// Why the transfer needs a review, otherwise null.
    #[schema(required, value_type = Option<ReviewReason>)]
    reason: Option<String>,
    /// When `RillPay` finished confirming the transfer.
    #[schema(value_type = String, format = DateTime, example = "2026-12-25T08:00:00Z")]
    confirmed_at: DateTime<Utc>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct Transactions {
    /// Newest first, up to 20. A page can hold fewer even when `next` is set.
    pub transactions: Vec<Transaction>,
    /// Send this as `cursor` to get older transactions. Null on the last page.
    #[schema(required, example = json!(null))]
    next: Option<String>,
}

fn plain(value: Option<String>) -> Option<String> {
    value.map(|text| {
        text.parse::<BigDecimal>()
            .map_or(text, |number| number.normalized().to_plain_string())
    })
}

/// Credit-only events can leave a page short even when older transfers exist.
pub async fn recent(
    db: &impl ConnectionTrait,
    order: &orders::Model,
    limit: usize,
) -> Result<Vec<Transaction>> {
    let mut rows = Vec::with_capacity(limit);
    let mut cursor = None;
    while rows.len() < limit {
        let batch = page(db, order, cursor.as_deref()).await?;
        rows.extend(batch.transactions.into_iter().take(limit - rows.len()));
        cursor = batch.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(rows)
}

/// One page from the event log, which records every transfer in the order it was settled.
pub async fn page(
    db: &impl ConnectionTrait,
    order: &orders::Model,
    cursor: Option<&str>,
) -> Result<Transactions> {
    use domain_events::{Column, Entity};
    let of_order = || Entity::find().filter(Column::Aggregate.eq(&order.id));
    let mut query = of_order().filter(Column::Kind.is_in([
        "payment.review",
        "payment.partial",
        "payment.paid",
        "payment.excess",
        "deposit.accumulated",
        CREDITED,
    ]));
    if let Some(cursor) = cursor.filter(|text| !text.is_empty()) {
        let version: i64 = cursor.parse().ok().context("INVALID_CURSOR")?;
        query = query.filter(Column::Version.lt(version));
    }
    let mut events = query
        .order_by_desc(Column::Version)
        .limit(PAGE as u64 + 1)
        .all(db)
        .await?;
    let more = events.len() > PAGE;
    events.truncate(PAGE);
    let next = events
        .last()
        .filter(|_| more)
        .map(|event| event.version.to_string());

    let mut transactions = Vec::with_capacity(events.len());
    for event in events {
        let receipt: Receipt = serde_json::from_value(event.payload)?;
        // Lowering the minimum credits money that arrived earlier. It is not a new transfer.
        if event.causation_id.is_some() {
            continue;
        }
        let review = receipt.outcome == Outcome::Review;
        transactions.push(Transaction {
            accumulating: false,
            status: if review { "review" } else { "confirmed" },
            chain_id: receipt.chain_id,
            tx: receipt.tx,
            log_index: receipt.log_index,
            block: receipt.block,
            address: receipt.address,
            contract: receipt.contract,
            token: receipt.token,
            amount: plain(receipt.amount),
            value: plain(receipt.value),
            credit_id: receipt.credit_id,
            reason: receipt.reason,
            confirmed_at: event.occurred_at.to_utc(),
        });
    }
    attach_settlement(db, &mut transactions).await?;
    Ok(Transactions { transactions, next })
}

// Accumulated receipts are immutable. A later credit links only the matching
// transfers, even when their receipts fall on different history pages.
async fn attach_settlement(
    db: &impl ConnectionTrait,
    transactions: &mut [Transaction],
) -> Result<()> {
    use transfers::Column as T;
    let mut keys = sea_orm::Condition::any();
    let mut entries = std::collections::HashMap::new();
    for entry in transactions {
        if entry.credit_id.is_some() {
            continue;
        }
        let tx = entry.tx.parse::<Bytes32>()?;
        keys = keys.add(
            sea_orm::Condition::all()
                .add(T::Chain.eq(entry.chain_id))
                .add(T::Tx.eq(tx))
                .add(T::Idx.eq(entry.log_index)),
        );
        entries.insert((entry.chain_id, tx, entry.log_index), entry);
    }
    if entries.is_empty() {
        return Ok(());
    }
    let credits = transfers::Entity::find()
        .select_only()
        .filter(T::Status.eq("confirmed"))
        .columns([
            T::Chain,
            T::Tx,
            T::Idx,
            T::CreditId,
            T::PaymentAccumulating,
            T::Value,
        ])
        .filter(keys)
        .into_tuple::<(i32, Bytes32, i32, Option<String>, bool, BigDecimal)>()
        .all(db)
        .await?;
    for (chain, tx, idx, credit, accumulating, value) in credits {
        if let Some(entry) = entries.get_mut(&(chain, tx, idx)) {
            // A review decision supersedes the original receipt in place.
            entry.status = "confirmed";
            entry.reason = None;
            entry.value = Some(value.normalized().to_plain_string());
            entry.credit_id = credit;
            entry.accumulating = accumulating;
        }
    }
    Ok(())
}
