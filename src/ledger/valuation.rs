//! Convert the sum at each recorded rate once. Individual receipt values are
//! floored for display and cannot be summed without losing recurring fractions.
use crate::{
    pricing::ledger_value,
    storage::entity::{
        quotes,
        transfers::{Column as T, Entity},
    },
};
use anyhow::Result;
use bigdecimal::BigDecimal;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect, Select,
};

fn confirmed(order: &str) -> Select<Entity> {
    Entity::find()
        .inner_join(quotes::Entity)
        .filter(quotes::Column::OrderId.eq(order))
        .filter(T::Status.eq("confirmed"))
}

async fn by_rate(
    db: &impl ConnectionTrait,
    rows: Select<Entity>,
) -> Result<Vec<(BigDecimal, BigDecimal)>> {
    Ok(rows
        .select_only()
        .column(T::Rate)
        .column_as(T::Amount.sum(), "tokens")
        .group_by(T::Rate)
        .into_tuple()
        .all(db)
        .await?)
}

async fn total(db: &impl ConnectionTrait, rows: Select<Entity>) -> Result<BigDecimal> {
    Ok(by_rate(db, rows)
        .await?
        .into_iter()
        .map(|(rate, tokens)| ledger_value(&tokens, &rate))
        .sum())
}

pub async fn received(db: &impl ConnectionTrait, order: &str) -> Result<BigDecimal> {
    total(
        db,
        confirmed(order).filter(T::PaymentAccumulating.eq(false)),
    )
    .await
}

pub async fn qualified_deposits(
    db: &impl ConnectionTrait,
    order: &str,
    releasing: &str,
) -> Result<BigDecimal> {
    let qualified = Condition::any()
        .add(T::CreditId.is_not_null())
        .add(T::ReadyFor.eq(order))
        .add(T::Quote.eq(releasing));
    total(db, confirmed(order).filter(qualified)).await
}

/// Subtract same-rate transfers in token units before rounding the request up.
/// A one-token installment at 3 tokens/USD leaves exactly two tokens due on $1.
pub async fn payment_balance(
    db: &impl ConnectionTrait,
    order: &str,
    quote: &str,
    amount: &BigDecimal,
    rate: &BigDecimal,
) -> Result<BigDecimal> {
    let rows = confirmed(order).filter(
        Condition::any()
            .add(T::PaymentAccumulating.eq(false))
            .add(T::Quote.eq(quote)),
    );
    let mut due = amount * rate;
    for (previous, tokens) in by_rate(db, rows).await? {
        if previous == *rate {
            due -= tokens;
        } else {
            due -= ledger_value(&tokens, &previous) * rate;
        }
    }
    Ok(due)
}
