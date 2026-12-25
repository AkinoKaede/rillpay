//! Receiver balances that can be swept, with the prices that decide whether a sweep pays off.

use crate::storage::{
    bytes::{Address, Bytes32},
    entity::{assets, orders, pending_transfers, quotes, receivers, usd_rates},
    from_now,
};
use anyhow::Result;
use bigdecimal::BigDecimal;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DbBackend, EntityTrait, FromQueryResult, JoinType,
    QueryFilter, QuerySelect, QueryTrait, RelationTrait, Select,
    sea_query::{Expr, ExprTrait, Func, Order, Query, WindowStatement},
};

/// Balances worth this much are collected without waiting for more payments.
const LARGE_USD: i32 = 1000;
/// Enough balances on one chain to share the cost of a transaction.
const FULL_BATCH: i64 = 8;
const MAX_ROWS: u64 = 256;

const PRICE: &str = "price";
const NATIVE: &str = "native";
const GAS: &str = "gas";

#[derive(Clone, Debug, FromQueryResult)]
pub struct Item {
    pub id: String,
    pub chain: i32,
    pub salt: Bytes32,
    pub contract: Address,
}

#[derive(Clone, Debug, FromQueryResult)]
pub struct Candidate {
    #[sea_orm(nested)]
    pub item: Item,
    pub usd: BigDecimal,
    pub gas_rate: BigDecimal,
}

/// Quotes that hold funds, are not reserved by another sweep and have nothing left to confirm.
pub fn sweepable() -> Condition {
    let confirming = pending_transfers::Entity::find()
        .select_only()
        .column(pending_transfers::Column::Chain)
        .filter(
            Expr::col((pending_transfers::Entity, pending_transfers::Column::Quote))
                .equals((quotes::Entity, quotes::Column::Id)),
        )
        .into_query();
    Condition::all()
        .add(quotes::Column::Balance.gt(0))
        .add(quotes::Column::SweepTx.is_null())
        .add(Expr::not_exists(confirming))
}

fn balances() -> Select<quotes::Entity> {
    quotes::Entity::find()
        .join(JoinType::InnerJoin, quotes::Relation::Orders.def())
        .join(JoinType::InnerJoin, quotes::Relation::Receivers.def())
        .join(JoinType::InnerJoin, quotes::Relation::Assets.def())
        .filter(sweepable())
        .select_only()
        .column(quotes::Column::Id)
        .column(assets::Column::Chain)
        .column(receivers::Column::Salt)
        .column(assets::Column::Contract)
}

pub async fn find(
    db: &impl ConnectionTrait,
    application_id: &str,
    quote: &str,
) -> Result<Option<Item>> {
    Ok(balances()
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(quotes::Column::Id.eq(quote))
        .into_model::<Item>()
        .one(db)
        .await?)
}

/// A large or aged balance can share a transaction with other applications on the same chain.
pub async fn due(
    db: &impl ConnectionTrait,
    wait_secs: u32,
    threshold: &BigDecimal,
) -> Result<Vec<Candidate>> {
    let wait = i64::from(wait_secs);
    let balance = || Expr::col((quotes::Entity, quotes::Column::Balance));
    let price = || Expr::col((PRICE, usd_rates::Column::Rate));
    let usd = || balance().div(price());
    let waited = |column: quotes::Column, seconds: i64| {
        Expr::col((quotes::Entity, column)).lte(from_now(-seconds))
    };
    let urgent = || {
        Condition::any()
            .add(usd().gte(LARGE_USD))
            .add(quotes::Column::PendingSince.is_null())
    };

    let select = balances()
        .filter(
            Condition::any()
                .add(quotes::Column::SweepRetryAt.is_null())
                .add(waited(quotes::Column::SweepRetryAt, 0)),
        )
        .column(quotes::Column::Asset)
        // A deposit account that is still receiving waits for a quiet moment, but not forever.
        .filter(
            urgent()
                .add(orders::Column::Kind.ne("deposit"))
                .add(waited(quotes::Column::LastReceived, wait))
                .add(waited(quotes::Column::PendingSince, 3 * wait)),
        );
    let mut eligible = select.into_query();
    eligible
        .join_as(
            JoinType::InnerJoin,
            usd_rates::Entity,
            PRICE,
            Expr::col((PRICE, usd_rates::Column::Coin))
                .equals((assets::Entity, assets::Column::Symbol)),
        )
        .join_as(
            JoinType::InnerJoin,
            assets::Entity,
            NATIVE,
            Condition::all()
                .add(
                    Expr::col((NATIVE, assets::Column::Chain))
                        .equals((assets::Entity, assets::Column::Chain)),
                )
                .add(
                    Expr::col((NATIVE, assets::Column::Contract))
                        .eq(Address(alloy::primitives::Address::ZERO)),
                ),
        )
        .join_as(
            JoinType::InnerJoin,
            usd_rates::Entity,
            GAS,
            Expr::col((GAS, usd_rates::Column::Coin)).equals((NATIVE, assets::Column::Symbol)),
        )
        .and_where(balance().gte(Expr::val(threshold.clone()).mul(price())))
        .expr_as(usd(), "usd")
        .expr_as(Expr::col((GAS, usd_rates::Column::Rate)), "gas_rate")
        .expr_as(
            usd()
                .gte(LARGE_USD)
                .or(quotes::Column::PendingSince.is_null())
                .or(waited(quotes::Column::PendingSince, wait)),
            "due",
        );

    let together = WindowStatement::partition_by("chain");
    let columns = [
        "id", "chain", "salt", "contract", "usd", "gas_rate", "asset",
    ];
    let batches = Query::select()
        .columns(columns)
        .expr_window_as(Func::count(Expr::col("id")), together.clone(), "batch_size")
        .expr_window_as(
            Func::cust("bool_or").arg(Expr::col("due")),
            together,
            "batch_due",
        )
        .from_subquery(eligible, "eligible")
        .to_owned();
    let query = Query::select()
        .columns(columns)
        .from_subquery(batches, "batches")
        .cond_where(
            Condition::any()
                .add(Expr::col("batch_size").gte(FULL_BATCH))
                .add(Expr::col("batch_due")),
        )
        .order_by("asset", Order::Asc)
        .order_by("usd", Order::Desc)
        .order_by("id", Order::Asc)
        .limit(MAX_ROWS)
        .to_owned();
    Ok(
        Candidate::find_by_statement(DbBackend::Postgres.build(&query))
            .all(db)
            .await?,
    )
}

/// Retry only isolated failures. A manual sweep may still be requested immediately.
pub async fn defer(db: &impl ConnectionTrait, ids: &[&str]) -> Result<()> {
    quotes::Entity::update_many()
        .filter(quotes::Column::Id.is_in(ids.iter().copied()))
        .filter(sweepable())
        .filter(
            Condition::any()
                .add(quotes::Column::SweepRetryAt.is_null())
                .add(Expr::col(quotes::Column::SweepRetryAt).lte(Expr::current_timestamp())),
        )
        .col_expr(
            quotes::Column::SweepRetryAt,
            Expr::cust("now() + interval '1 minute' * (1 << LEAST(sweep_failures, 6))"),
        )
        .col_expr(
            quotes::Column::SweepFailures,
            Expr::cust("LEAST(sweep_failures + 1, 6)"),
        )
        .exec(db)
        .await?;
    Ok(())
}
