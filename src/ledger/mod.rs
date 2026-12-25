mod debit;
pub mod minimums;
pub mod review;
pub mod valuation;
use crate::{
    blockchain::{decoder::Direction, ingestion::Matched},
    deposits,
    events::{self, Event, Receipt},
    id,
    payments::{
        receivers as routing,
        settlement::{self, Outcome},
    },
    pricing,
    storage::{
        bytes::{Address, Bytes32},
        entity::{
            assets, deposit_credits, orders, quotes, receiver_observations, receivers, transfers,
        },
    },
};
use anyhow::{Context, Result, ensure};
use bigdecimal::{BigDecimal, num_bigint::BigInt};
use chrono::{DateTime, FixedOffset};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, QuerySelect, Set, sea_query::Expr,
};

#[derive(Debug, thiserror::Error)]
pub enum PostingError {
    #[error("TX_MISMATCH")]
    WrongQuote,
    #[error("NOT_FOUND")]
    Missing,
}

// Lock the order before checking the quote. This serializes arrivals across chains.
pub async fn post(
    db: &DatabaseTransaction,
    chain: i32,
    height: i64,
    observed: DateTime<FixedOffset>,
    event: &Matched,
) -> Result<bool> {
    let order = orders::Entity::find_by_id(&event.order)
        .lock_exclusive()
        .one(db)
        .await?
        .context(PostingError::Missing)?;
    let movement = &event.movement;
    let address = Address(movement.address);
    let receiver = receivers::Entity::find_by_id(address)
        .one(db)
        .await?
        .context(PostingError::Missing)?;
    ensure!(receiver.order_id == order.id, PostingError::WrongQuote);
    let hash = Bytes32(movement.tx);
    let idx = movement.idx;
    let units: BigInt = movement.units.to_string().parse()?;
    let asset = routing::asset_for(db, chain, movement.contract).await?;
    if movement.direction == Direction::Swept {
        if let Some(asset) = asset
            && let Some(quote) = routing::find_quote(db, address, &asset.id).await?
        {
            let amount = BigDecimal::new(units, asset.decimals.into());
            debit::post(db, chain, hash, idx, &order, &quote, amount).await?;
        }
        return Ok(false);
    }

    // Locking the owning order serializes a manual lookup, the scanner and
    // concurrent payments on other chains, including the first asset choice.
    let key = (chain, hash, idx);
    if let Some((saved, quote)) = transfers::Entity::find_by_id(key)
        .find_also_related(quotes::Entity)
        .one(db)
        .await?
    {
        ensure!(
            quote.is_some_and(|q| q.order_id == order.id && q.address == address),
            PostingError::WrongQuote
        );
        return Ok(saved.status == "review");
    }
    if let Some(saved) = receiver_observations::Entity::find_by_id(key)
        .one(db)
        .await?
    {
        ensure!(
            saved.order_id == order.id && saved.address == address,
            PostingError::WrongQuote
        );
        return Ok(true);
    }

    let amount = asset
        .as_ref()
        .map(|a| BigDecimal::new(units.clone(), a.decimals.into()));
    let hold = async |reason: &str| -> Result<bool> {
        receiver_observations::Entity::insert(receiver_observations::ActiveModel {
            chain: Set(chain),
            tx: Set(hash),
            idx: Set(idx),
            block: Set(height),
            order_id: Set(order.id.clone()),
            application_id: Set(order.application_id.clone()),
            address: Set(address),
            contract: Set(Address(movement.contract)),
            asset: Set(asset.as_ref().map(|a| a.id.clone())),
            units: Set(units.clone().into()),
            amount: Set(amount.clone()),
            observed: Set(observed),
            reason: Set(reason.to_owned()),
            resolution: Set(None),
        })
        .exec_without_returning(db)
        .await?;
        let receipt = Receipt {
            outcome: Outcome::Review,
            id: order.id.clone(),
            order_id: order.reference.clone(),
            chain_id: chain,
            tx: hash.to_string(),
            log_index: idx,
            block: height,
            address,
            contract: Address(movement.contract),
            token: asset.as_ref().map(|a| a.symbol.clone()),
            units: units.to_string(),
            amount: amount.as_ref().map(BigDecimal::to_plain_string),
            currency: order.fiat.clone(),
            value: None,
            rate: None,
            credit: None,
            credit_id: None,
            reason: Some(reason.to_owned()),
        };
        events::append(
            db,
            Some(&order.application_id),
            &order.id,
            Event::Settled(&receipt),
            None,
        )
        .await?;
        Ok(true)
    };
    let Some(asset) = asset.as_ref() else {
        return hold("unknown_asset").await;
    };
    if !routing::allowed(&order, asset) {
        return hold("asset_disabled").await;
    }
    let early = routing::predates_registration(db, address, chain, height, observed).await?;
    let selected = routing::selected_asset(db, &order).await?;
    let mismatch = !routing::matches_selection(&order, asset, selected.as_ref());
    // A deposit address may outlive its original quote by years. Only a
    // current price can value a new transfer, even for an existing address.
    let current = if deposits::converts(&order) {
        let latest = pricing::saved(db, &order.fiat, &asset.symbol).await?;
        let Some(price) = latest.filter(|price| !price.stale) else {
            return hold("unpriced").await;
        };
        Some(price)
    } else {
        None
    };
    let mut quote = match routing::find_quote(db, address, &asset.id).await? {
        Some(q) => q,
        None if mismatch => return hold("asset_mismatch").await,
        None if early => return hold("before_registration").await,
        None => {
            let direct =
                routing::direct_quote(db, &order, &receiver, asset, observed, current.as_ref());
            match direct.await? {
                Some(q) => q,
                None => return hold("unpriced").await,
            }
        }
    };
    if order.kind == "payment"
        && let Some(previous) =
            routing::historical_price(db, &order, asset, &quote, observed).await?
    {
        quote.rate = previous.rate;
        quote.accept_until = Some(previous.accept_until);
    }
    ensure!(quote.order_id == order.id, PostingError::WrongQuote);
    // Payment cancellation and settlement serialize on the order lock.
    // Approving a late payment can mark it paid, but never reopens the address.
    let closed = if order.kind == "payment" {
        order.status == "closed" || order.closes.is_some()
    } else {
        order.status == "closed" && order.closes.is_none_or(|end| observed >= end)
    };
    let reason = if early {
        Some("before_registration")
    } else if mismatch {
        Some("asset_mismatch")
    } else if closed {
        Some("late")
    } else {
        None
    };
    let review = reason.is_some();
    let status = if review { "review" } else { "confirmed" };
    let rate = if let Some(price) = current {
        price.rate
    } else if quote.source == "manual"
        || (!review
            && order.kind == "payment"
            && quote.accept_until.is_some_and(|end| observed >= end))
    {
        // Use a fresh rate for this transfer only. Other blocks may still
        // belong to the original quote, even if they are processed later.
        let latest = pricing::saved(db, &order.fiat, &asset.symbol).await?;
        let Some(price) = latest.filter(|price| !price.stale) else {
            return hold("unpriced").await;
        };
        price.rate
    } else {
        quote.rate.clone()
    };
    let amount = amount.context(PostingError::Missing)?;
    let value = pricing::ledger_value(&amount, &rate);
    let usd_value = usd_value(db, &order.fiat, &asset.symbol, &amount, &value).await?;
    let accumulating = order.kind == "payment" && order.status != "paid" && !review;
    let inserted = transfers::Entity::insert(transfers::ActiveModel {
        chain: Set(chain),
        tx: Set(hash),
        idx: Set(idx),
        quote: Set(quote.id.clone()),
        credit_id: Set(None),
        ready_for: Set(None),
        payment_accumulating: Set(accumulating),
        block: Set(height),
        units: Set(units.clone().into()),
        amount: Set(amount.clone()),
        value: Set(value.clone()),
        rate: Set(rate.clone()),
        status: Set(status.into()),
        resolution: Set(None),
        observed: Set(observed),
        application_id: Set(order.application_id.clone()),
        usd_value: Set(usd_value),
    })
    .on_conflict(
        sea_orm::sea_query::OnConflict::new()
            .do_nothing()
            .to_owned(),
    )
    .exec_without_returning(db)
    .await?;
    if inserted == 0 {
        let existing = transfers::Entity::find_by_id((chain, hash, idx))
            .one(db)
            .await?
            .context(PostingError::Missing)?;
        ensure!(existing.quote == quote.id, PostingError::WrongQuote);
        return Ok(existing.status == "review");
    }
    if quote.balance == 0 {
        crate::blockchain::confirmations::bind_pending(db, &quote, asset).await?;
    }
    // The order lock protects both the sum and the transition of the entire
    // group. A retry of a previously counted transfer returned above.
    let payment_met = if accumulating {
        accumulate_payment(db, &quote, asset).await?
    } else {
        quote.payment_met
    };
    quotes::Entity::update(quotes::ActiveModel {
        payment_met: Set(payment_met),
        id: Set(quote.id.clone()),
        balance: Set(&quote.balance + &amount),
        last_received: Set(Some(observed)),
        pending_since: Set(if quote.balance == 0 {
            Some(observed)
        } else {
            quote.pending_since
        }),
        ..Default::default()
    })
    .exec_without_returning(db)
    .await?;
    let credit = if order.kind == "deposit" && !review {
        deposit_credit(db, &order, &quote.id, &asset.min_deposit).await?
    } else {
        None
    };
    let total = if review || (accumulating && !payment_met) {
        order.paid.clone()
    } else if !accumulating && &value * &rate == amount {
        // Exact conversions leave all prior fractional carries unchanged.
        &order.paid + &value
    } else {
        valuation::received(db, &order.id).await?
    };
    let settlement = settlement::settle(&order, total, review, credit);
    if !review {
        apply_settlement(db, &order, &quote, observed, &settlement).await?;
    }
    let receipt = Receipt {
        outcome: settlement.outcome,
        id: order.id.clone(),
        order_id: order.reference,
        chain_id: chain,
        tx: hash.to_string(),
        log_index: idx,
        block: height,
        address,
        contract: Address(movement.contract),
        token: Some(asset.symbol.clone()),
        units: units.to_string(),
        amount: Some(amount.to_plain_string()),
        currency: order.fiat,
        value: Some(value.to_plain_string()),
        rate: Some(rate.to_plain_string()),
        credit: settlement.credit.as_ref().map(BigDecimal::to_plain_string),
        credit_id: settlement.credit.as_ref().map(|_| id("crd")),
        reason: reason.map(str::to_owned),
    };
    let cause = events::append(
        db,
        Some(&order.application_id),
        &order.id,
        Event::Settled(&receipt),
        None,
    )
    .await?;
    if let (Some(credit_id), Some(credit)) = (receipt.credit_id, settlement.credit) {
        record_credit(db, &order.id, &quote.id, credit_id, credit, cause).await?;
    }
    events::append(
        db,
        Some(&order.application_id),
        &order.id,
        Event::BalanceChanged {
            quote: &quote.id,
            balance: (quote.balance + amount).to_plain_string(),
            tx: hash,
        },
        Some(cause),
    )
    .await?;
    metrics::counter!("rillpay_transfers_total","status"=>status).increment(1);
    Ok(review)
}

async fn deposit_credit(
    db: &DatabaseTransaction,
    order: &orders::Model,
    quote: &str,
    minimum: &BigDecimal,
) -> Result<Option<BigDecimal>> {
    let tokens = deposits::pending_tokens(db, quote, "deposit").await?;
    if tokens <= 0 || tokens < *minimum {
        return Ok(None);
    }
    use transfers::Column as T;
    // Only qualified groups contribute to the account remainder. The order lock
    // serializes credits across addresses, including retries and simultaneous deposits.
    let available = valuation::qualified_deposits(db, &order.id, quote).await? - &order.credited;
    ensure!(available >= 0, "Inconsistent deposit total");
    let precision = order
        .deposit_precision
        .context("Missing deposit precision")?;
    let credit = available.with_scale(i64::from(precision));
    orders::Entity::update(orders::ActiveModel {
        id: Set(order.id.clone()),
        deposit_remainder: Set(available - &credit),
        ..Default::default()
    })
    .exec_without_returning(db)
    .await?;
    if credit > 0 {
        return Ok(Some(credit));
    }
    // Remember transfers below one credit unit until the next positive credit.
    // They have already passed their own token minimum and contributed once.
    transfers::Entity::update_many()
        .col_expr(T::ReadyFor, Expr::value(order.id.clone()))
        .filter(T::Quote.eq(quote))
        .filter(T::Status.eq("confirmed"))
        .filter(T::CreditId.is_null())
        .filter(T::ReadyFor.is_null())
        .exec(db)
        .await?;
    Ok(None)
}

async fn record_credit(
    db: &DatabaseTransaction,
    order: &str,
    quote: &str,
    credit_id: String,
    credit: BigDecimal,
    cause: uuid::Uuid,
) -> Result<()> {
    deposit_credits::Entity::insert(deposit_credits::ActiveModel {
        id: Set(credit_id.clone()),
        order_id: Set(order.into()),
        amount: Set(credit),
        event_id: Set(cause),
    })
    .exec_without_returning(db)
    .await?;
    use transfers::Column as T;
    let included = sea_orm::Condition::any()
        .add(T::ReadyFor.eq(order))
        .add(T::Quote.eq(quote));
    let linked = transfers::Entity::update_many()
        .col_expr(T::CreditId, Expr::value(credit_id))
        .col_expr(T::ReadyFor, Expr::value(Option::<String>::None))
        .filter(included)
        .filter(T::Status.eq("confirmed"))
        .filter(T::CreditId.is_null())
        .exec(db)
        .await?;
    ensure!(linked.rows_affected > 0, "missing deposit transfers");
    Ok(())
}

async fn accumulate_payment(
    db: &DatabaseTransaction,
    quote: &quotes::Model,
    asset: &assets::Model,
) -> Result<bool> {
    let pending = deposits::pending_tokens(db, &quote.id, "payment").await?;
    if pending > 0 && (quote.payment_met || pending >= asset.min_deposit) {
        transfers::Entity::update_many()
            .col_expr(transfers::Column::PaymentAccumulating, Expr::value(false))
            .filter(transfers::Column::Quote.eq(&quote.id))
            .filter(transfers::Column::PaymentAccumulating.eq(true))
            .exec(db)
            .await?;
        return Ok(true);
    }
    Ok(false)
}

async fn apply_settlement(
    db: &DatabaseTransaction,
    order: &orders::Model,
    quote: &quotes::Model,
    observed: DateTime<FixedOffset>,
    settlement: &settlement::Settlement,
) -> Result<()> {
    let mut update = orders::ActiveModel {
        id: Set(order.id.clone()),
        paid: Set(settlement.total.clone()),
        ..Default::default()
    };
    if order.selected.is_none()
        && (order.kind == "payment" || order.mixed || quote.source != "manual")
    {
        update.selected = Set(Some(quote.asset.clone()));
    }
    if settlement.outcome == Outcome::Paid {
        update.status = Set("paid".into());
        update.paid_at = Set(Some(observed));
    }
    if let Some(credit) = &settlement.credit {
        update.credited = Set(&order.credited + credit);
    }
    orders::Entity::update(update)
        .exec_without_returning(db)
        .await?;

    Ok(())
}

async fn usd_value(
    db: &DatabaseTransaction,
    currency: &str,
    symbol: &str,
    amount: &BigDecimal,
    value: &BigDecimal,
) -> Result<Option<BigDecimal>> {
    Ok(if currency == "USD" {
        Some(value.clone())
    } else {
        crate::storage::entity::usd_rates::Entity::find_by_id(symbol)
            .one(db)
            .await?
            .filter(|r| r.rate > 0)
            .map(|r| pricing::ledger_value(amount, &r.rate))
    })
}

async fn settle_adjustment(
    db: &DatabaseTransaction,
    order: &orders::Model,
    quote: &quotes::Model,
    asset: &assets::Model,
    transfer: transfers::Model,
    settlement: settlement::Settlement,
    changed: uuid::Uuid,
) -> Result<()> {
    apply_settlement(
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
        record_credit(db, &order.id, &quote.id, credit_id, amount, cause).await?;
    }
    Ok(())
}
