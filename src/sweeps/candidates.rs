//! Receiver balances that can be swept, with the prices that decide whether a sweep pays off.

use crate::storage::{
    bytes::{Address, Bytes32},
    entity::{
        assets, config, effective_rates, orders, pending_transfers, quotes, receivers, rpc_networks,
    },
    from_now,
};
use anyhow::Result;
use bigdecimal::BigDecimal;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DbBackend, EntityTrait, FromQueryResult, JoinType,
    QueryFilter, QuerySelect, QueryTrait, RelationTrait, Select,
    sea_query::{Expr, ExprTrait, Func, Order, Query, WindowStatement},
};

pub const MAX_BATCH_TRIGGER: i32 = 64;
pub const MAX_WAIT_HOURS: i32 = 720;
const MAX_ROWS: u64 = 256;

const PRICE: &str = "price";
const NATIVE: &str = "native";
const GAS: &str = "gas";

#[derive(Clone, Debug)]
pub struct Policy {
    pub currency: String,
    pub threshold: Option<BigDecimal>,
    pub large_threshold: Option<BigDecimal>,
    pub batch_trigger: Option<i32>,
    pub max_wait_hours: Option<i32>,
}

impl Policy {
    pub fn from_config(config: &config::Model) -> Self {
        Self {
            currency: config.sweep_currency.clone(),
            threshold: config.threshold.clone(),
            large_threshold: config.large_threshold.clone(),
            batch_trigger: config.batch_trigger,
            max_wait_hours: config.max_wait_hours,
        }
    }

    pub const fn has_trigger(&self) -> bool {
        self.threshold.is_some()
            || self.large_threshold.is_some()
            || self.batch_trigger.is_some()
            || self.max_wait_hours.is_some()
    }
}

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
    pub value: Option<BigDecimal>,
    pub gas_rate: Option<BigDecimal>,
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
        .filter(assets::Column::Chain.ne(crate::networks::RETIRED_BLAST))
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

pub async fn find_many(
    db: &impl ConnectionTrait,
    application_id: &str,
    quote_ids: &[String],
) -> Result<Vec<Item>> {
    if quote_ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(balances()
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(quotes::Column::Id.is_in(quote_ids.iter().cloned()))
        .into_model::<Item>()
        .all(db)
        .await?)
}

/// Apply the policy to all eligible balances on a chain, before limiting worker load.
pub async fn due(
    db: &impl ConnectionTrait,
    wait_secs: u32,
    policy: &Policy,
) -> Result<Vec<Candidate>> {
    if !policy.has_trigger() {
        return Ok(Vec::new());
    }
    let wait = i64::from(wait_secs);
    let balance = || Expr::col((quotes::Entity, quotes::Column::Balance));
    let asset_rate = || {
        Expr::case(
            Expr::col((assets::Entity, assets::Column::Symbol)).eq(policy.currency.as_str()),
            Expr::val(1),
        )
        .finally(Expr::col((PRICE, effective_rates::Column::Rate)))
    };
    let gas_rate = || {
        Expr::case(
            Expr::col((NATIVE, assets::Column::Symbol)).eq(policy.currency.as_str()),
            Expr::val(1),
        )
        .finally(Expr::col((GAS, effective_rates::Column::Rate)))
    };
    let value = || balance().div(asset_rate());
    let waited = |column: quotes::Column, seconds: i64| {
        Expr::col((quotes::Entity, column)).lte(from_now(-seconds))
    };
    let urgent = || {
        let mut cond = Condition::any().add(quotes::Column::PendingSince.is_null());
        if let Some(large) = &policy.large_threshold {
            cond = cond.add(value().gte(large.clone()));
        }
        if let Some(hours) = policy.max_wait_hours {
            cond = cond.add(waited(
                quotes::Column::PendingSince,
                i64::from(hours) * 3600,
            ));
        }
        cond
    };

    let disabled = rpc_networks::Entity::find()
        .select_only()
        .column(rpc_networks::Column::Chain)
        .filter(rpc_networks::Column::Disabled.eq(true))
        .into_query();
    let select = balances()
        .filter(Expr::col((assets::Entity, assets::Column::Chain)).not_in_subquery(disabled))
        .filter(
            Condition::any()
                .add(quotes::Column::SweepRetryAt.is_null())
                .add(waited(quotes::Column::SweepRetryAt, 0)),
        )
        .column(quotes::Column::PendingSince)
        // A deposit account that is still receiving waits for a quiet moment, but not forever.
        .filter(
            urgent()
                .add(orders::Column::Kind.ne("deposit"))
                .add(waited(quotes::Column::LastReceived, wait))
                .add(waited(quotes::Column::PendingSince, 3 * wait)),
        );
    let mut ready = urgent();
    if policy.threshold.is_some() {
        // A missing asset price waives the amount threshold after the usual
        // wait. It must not bypass the deposit quiet period above.
        ready = ready.add(
            asset_rate()
                .is_null()
                .and(waited(quotes::Column::PendingSince, wait)),
        );
    }
    let mut eligible = select.into_query();
    eligible
        .join_as(
            JoinType::LeftJoin,
            effective_rates::Entity,
            PRICE,
            Condition::all()
                .add(Expr::col((PRICE, effective_rates::Column::Fiat)).eq(policy.currency.as_str()))
                .add(
                    Expr::col((PRICE, effective_rates::Column::Coin))
                        .equals((assets::Entity, assets::Column::Symbol)),
                ),
        )
        .join_as(
            JoinType::LeftJoin,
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
            JoinType::LeftJoin,
            effective_rates::Entity,
            GAS,
            Condition::all()
                .add(Expr::col((GAS, effective_rates::Column::Fiat)).eq(policy.currency.as_str()))
                .add(
                    Expr::col((GAS, effective_rates::Column::Coin))
                        .equals((NATIVE, assets::Column::Symbol)),
                ),
        )
        .expr_as(value(), "value")
        .expr_as(gas_rate(), "gas_rate")
        .expr_as(ready, "ready");

    let together = WindowStatement::partition_by("chain");
    let columns = [
        "id",
        "chain",
        "salt",
        "contract",
        "value",
        "gas_rate",
        "pending_since",
    ];
    // Share the bounded page across chains and include both old and high-value balances.
    let mut largest = together.clone();
    largest
        .order_by_expr(Expr::col("value").is_null(), Order::Asc)
        .order_by("value", Order::Desc)
        .order_by("pending_since", Order::Asc)
        .order_by("id", Order::Asc);
    let mut oldest = together.clone();
    oldest
        .order_by("pending_since", Order::Asc)
        .order_by("id", Order::Asc);
    let batches = Query::select()
        .columns(columns)
        .expr_window_as(Func::cust("row_number"), largest, "value_rank")
        .expr_window_as(Func::cust("row_number"), oldest, "age_rank")
        .expr_window_as(Func::count(Expr::col("id")), together.clone(), "batch_size")
        .expr_window_as(
            Func::sum(Expr::col("value")),
            together.clone(),
            "total_value",
        )
        .expr_window_as(
            Func::min(Expr::col("pending_since")),
            together.clone(),
            "oldest",
        )
        .expr_window_as(
            Func::cust("bool_or").arg(Expr::col("ready")),
            together,
            "ready",
        )
        .from_subquery(eligible, "eligible")
        .to_owned();
    let mut trigger = Condition::any().add(Expr::col("ready"));
    if let Some(count) = policy.batch_trigger {
        trigger = trigger.add(Expr::col("batch_size").gte(i64::from(count)));
    }
    if let Some(threshold) = &policy.threshold {
        trigger = trigger.add(
            Expr::col("total_value")
                .gte(threshold.clone())
                .and(Expr::col("oldest").lte(from_now(-wait))),
        );
    }
    let query = Query::select()
        .columns(columns)
        .from_subquery(batches, "batches")
        .cond_where(trigger)
        .order_by_expr(Expr::cust("LEAST(value_rank, age_rank)"), Order::Asc)
        .order_by("pending_since", Order::Asc)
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
