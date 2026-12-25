use crate::{
    events::{self, Event, Receipt},
    id,
    payments::settlement,
    storage::entity::{assets, orders, quotes, transfers},
};
use anyhow::{Context, Result};
use bigdecimal::BigDecimal;
use sea_orm::{
    ColumnTrait, Condition, DatabaseTransaction, EntityTrait, JoinType, QueryFilter, QueryOrder,
    QuerySelect, RelationTrait, Set,
};

/// The administrator holds the asset lock, and ingestion holds a shared
/// catalog lock. New transfers therefore see either the old or the new floor.
pub async fn change_asset(
    db: &DatabaseTransaction,
    asset: &assets::Model,
    minimum: BigDecimal,
) -> Result<()> {
    if asset.min_deposit == minimum {
        return Ok(());
    }
    let updated = assets::Entity::update(assets::ActiveModel {
        id: Set(asset.id.clone()),
        min_deposit: Set(minimum.clone()),
        ..Default::default()
    })
    .exec(db)
    .await?;
    let changed = events::append(
        db,
        None,
        &asset.id,
        Event::AssetMinimumChanged {
            from: asset.min_deposit.to_plain_string(),
            to: minimum.to_plain_string(),
        },
        None,
    )
    .await?;
    if minimum < asset.min_deposit {
        reconcile(db, &updated, changed).await?;
    }
    Ok(())
}

async fn reconcile(
    db: &DatabaseTransaction,
    asset: &assets::Model,
    cause: uuid::Uuid,
) -> Result<()> {
    use transfers::Column as T;
    let candidates = transfers::Entity::find()
        .inner_join(quotes::Entity)
        .join(JoinType::InnerJoin, quotes::Relation::Orders.def())
        .filter(orders::Column::Status.eq("open"))
        .filter(T::Status.eq("confirmed"));
    let affected = Condition::any().add(T::PaymentAccumulating.eq(true)).add(
        Condition::all()
            .add(T::CreditId.is_null())
            .add(T::ReadyFor.is_null())
            .add(orders::Column::Kind.eq("deposit")),
    );
    let ids = candidates
        .filter(quotes::Column::Asset.eq(&asset.id))
        .filter(affected)
        .select_only()
        .column(quotes::Column::OrderId)
        .distinct()
        .order_by_asc(quotes::Column::OrderId)
        .into_tuple::<String>()
        .all(db)
        .await?;
    for id in ids {
        let Some(mut order) = orders::Entity::find_by_id(&id)
            .filter(orders::Column::Status.eq("open"))
            .lock_exclusive()
            .one(db)
            .await?
        else {
            continue;
        };
        release_groups(db, &mut order, asset, cause).await?;
    }
    Ok(())
}

async fn release_groups(
    db: &DatabaseTransaction,
    order: &mut orders::Model,
    asset: &assets::Model,
    cause: uuid::Uuid,
) -> Result<()> {
    let payment = order.kind == "payment";
    let groups = quotes::Entity::find()
        .filter(quotes::Column::OrderId.eq(&order.id))
        .filter(quotes::Column::Asset.eq(&asset.id));
    let mut released = None;
    for quote in groups.order_by_asc(quotes::Column::Id).all(db).await? {
        if payment {
            if super::accumulate_payment(db, &quote, asset).await? {
                quotes::Entity::update(quotes::ActiveModel {
                    id: Set(quote.id.clone()),
                    payment_met: Set(quote.balance > 0),
                    ..Default::default()
                })
                .exec_without_returning(db)
                .await?;
                released = Some(quote);
            }
        } else if let Some(credit) =
            super::deposit_credit(db, order, &quote.id, &asset.min_deposit).await?
        {
            settle_again(db, order, &quote, asset, Some(credit.clone()), cause).await?;
            order.credited += credit;
        }
    }
    // One status transition even if several addresses now qualify together.
    if let Some(quote) = released {
        settle_again(db, order, &quote, asset, None, cause).await?;
    }
    Ok(())
}

// Reuse the last relevant transfer as webhook context. The causation ID
// distinguishes this adjustment from a new transfer in transaction history.
async fn settle_again(
    db: &DatabaseTransaction,
    order: &orders::Model,
    quote: &quotes::Model,
    asset: &assets::Model,
    credit: Option<BigDecimal>,
    changed: uuid::Uuid,
) -> Result<()> {
    use transfers::Column as T;
    let mut rows = transfers::Entity::find()
        .filter(T::Status.eq("confirmed"))
        .filter(T::PaymentAccumulating.eq(false));
    if credit.is_some() {
        rows = rows
            .filter(T::CreditId.is_null())
            .filter(T::ReadyFor.is_null());
    }
    let transfer = rows
        .filter(T::Quote.eq(&quote.id))
        .order_by_desc(T::Observed)
        .order_by_desc(T::Block)
        .order_by_desc(T::Idx)
        .order_by_desc(T::Tx)
        .one(db)
        .await?
        .context("missing settlement transfer")?;
    let total = super::valuation::received(db, &order.id).await?;
    let settlement = settlement::settle(order, total, false, credit);
    super::apply_settlement(
        db,
        order,
        quote,
        chrono::Utc::now().fixed_offset(),
        &settlement,
    )
    .await?;
    let receipt = Receipt {
        outcome: settlement.outcome,
        id: order.id.clone(),
        order_id: order.reference.clone(),
        chain_id: transfer.chain,
        tx: transfer.tx.to_string(),
        log_index: transfer.idx,
        block: transfer.block,
        address: quote.address,
        contract: asset.contract,
        token: Some(asset.symbol.clone()),
        units: transfer.units.to_plain_string(),
        amount: Some(transfer.amount.to_plain_string()),
        currency: order.fiat.clone(),
        value: Some(transfer.value.to_plain_string()),
        rate: Some(transfer.rate.to_plain_string()),
        credit: settlement.credit.as_ref().map(BigDecimal::to_plain_string),
        credit_id: settlement.credit.as_ref().map(|_| id("crd")),
        reason: None,
    };
    let cause = events::append(
        db,
        Some(&order.application_id),
        &order.id,
        Event::Settled(&receipt),
        Some(changed),
    )
    .await?;
    if let (Some(credit_id), Some(amount)) = (receipt.credit_id, settlement.credit) {
        super::record_credit(db, &order.id, &quote.id, credit_id, amount, cause).await?;
    }
    Ok(())
}
