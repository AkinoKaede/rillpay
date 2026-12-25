use crate::{
    events::{self, Event},
    storage::{
        bytes::Bytes32,
        entity::{orders, quotes, sweep_postings},
    },
};
use anyhow::Result;
use bigdecimal::BigDecimal;
use sea_orm::{DatabaseTransaction, EntityTrait, Set, sea_query::OnConflict};

pub async fn post(
    db: &DatabaseTransaction,
    chain: i32,
    hash: Bytes32,
    idx: i32,
    order: &orders::Model,
    quote: &quotes::Model,
    amount: BigDecimal,
) -> Result<()> {
    let inserted = sweep_postings::Entity::insert(sweep_postings::ActiveModel {
        chain: Set(chain),
        tx: Set(hash),
        idx: Set(idx),
        quote: Set(quote.id.clone()),
        amount: Set(amount.clone()),
    })
    .on_conflict(OnConflict::new().do_nothing().to_owned())
    .exec_without_returning(db)
    .await?;
    if inserted == 0 {
        return Ok(());
    }
    let balance = (&quote.balance - amount).max(BigDecimal::from(0));
    let mut update = quotes::ActiveModel {
        id: Set(quote.id.clone()),
        balance: Set(balance.clone()),
        sweep_retry_at: Set(None),
        sweep_failures: Set(0),
        ..Default::default()
    };
    if balance == 0 {
        update.pending_since = Set(None);
        update.payment_met = Set(false);
        update.last_received = Set(None);
    }
    quotes::Entity::update(update)
        .exec_without_returning(db)
        .await?;
    crate::sweeps::reconciliation::observed(db, chain, &quote.id, hash).await?;
    events::append(
        db,
        Some(&order.application_id),
        &order.id,
        Event::BalanceChanged {
            quote: &quote.id,
            balance: balance.to_plain_string(),
            tx: hash,
        },
        None,
    )
    .await?;
    Ok(())
}
