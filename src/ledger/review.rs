//! Resolve a finalized receipt under the same catalog and order locks as ingestion.
use super::{
    accumulate_payment, deposit_credit, routing, settle_adjustment, settlement, usd_value,
    valuation,
};
use crate::{
    events::{self, Event, Receipt},
    field, id, pricing,
    storage::{
        bytes::Bytes32,
        entity::{assets, domain_events, orders, quotes, receiver_observations, transfers},
    },
};
use anyhow::{Context, Result, ensure};
use bigdecimal::BigDecimal;
use chrono::Utc;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter, QuerySelect, Set,
    sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Target {
    id: String,
    chain: i32,
    tx: Bytes32,
    idx: i32,
}

enum Pending {
    Priced(transfers::Model),
    Unpriced(receiver_observations::Model),
}

fn plain(value: &BigDecimal) -> String {
    value.normalized().to_plain_string()
}

// A preview runs the same minimum, precision and carry calculations in a
// transaction the caller rolls back. Only a matching preview can be committed.
pub async fn resolve(
    db: &DatabaseTransaction,
    application: &str,
    actor: &str,
    request: &Value,
    preview: bool,
) -> Result<Value> {
    let target: Target = serde_json::from_value(request.clone()).context("INVALID_INPUT")?;
    let key = (target.chain, target.tx, target.idx);
    db.execute_unprepared("LOCK TABLE assets IN SHARE MODE")
        .await?;
    let order = orders::Entity::find_by_id(&target.id)
        .filter(orders::Column::ApplicationId.eq(application))
        .lock_exclusive()
        .one(db)
        .await?
        .context("NOT_FOUND")?;
    use domain_events::Column as D;
    let event = domain_events::Entity::find()
        .filter(D::Aggregate.eq(&order.id))
        .filter(D::ApplicationId.eq(application))
        .filter(D::Kind.eq("payment.review"))
        .filter(Expr::cust_with_values(
            "payload @> $1::jsonb",
            [json!({
                "chain_id":target.chain, "tx":target.tx, "log_index":target.idx
            })],
        ))
        .one(db)
        .await?
        .context("NOT_FOUND")?;
    let receipt: Receipt = serde_json::from_value(event.payload)?;
    let observation = receiver_observations::Entity::find_by_id(key)
        .filter(receiver_observations::Column::ApplicationId.eq(application))
        .filter(receiver_observations::Column::OrderId.eq(&order.id))
        .one(db)
        .await?;
    let transfer = transfers::Entity::find_by_id(key)
        .filter(transfers::Column::ApplicationId.eq(application))
        .one(db)
        .await?;
    let pending = match (observation, transfer) {
        (Some(row), None) if row.resolution.is_none() => Pending::Unpriced(row),
        (None, Some(row)) if row.status == "review" && row.resolution.is_none() => {
            Pending::Priced(row)
        }
        _ => anyhow::bail!("REVIEW_RESOLVED"),
    };
    let mut result = json!({
        "id":order.id, "reference":order.reference, "kind":order.kind, "status":order.status,
        "currency":order.fiat, "due":plain(&order.amount), "paid":plain(&order.paid),
        "credited":plain(&order.credited), "reason":receipt.reason, "token":receipt.token,
        "contract":receipt.contract, "event":event.id,
    });
    let mut decision = json!({"by":actor, "at":Utc::now(), "reason":receipt.reason});
    if !preview && request["decision"] == "ignore" {
        decision["order"] = result;
        if matches!(pending, Pending::Unpriced(_)) {
            receiver_observations::Entity::update(receiver_observations::ActiveModel {
                chain: Set(target.chain),
                tx: Set(target.tx),
                idx: Set(target.idx),
                resolution: Set(Some(decision.clone())),
                ..Default::default()
            })
            .exec_without_returning(db)
            .await?;
        } else {
            save_decision(db, key, &decision).await?;
        }
        events::notify(db, Some(application), &order.id).await?;
        return Ok(decision);
    }
    ensure!(preview || request["decision"] == "confirm", "INVALID_INPUT");
    let asset = routing::asset_for(db, target.chain, receipt.contract.0).await?;
    let Some(asset) = asset.filter(|a| {
        routing::allowed(&order, a)
            && receipt.token.as_ref() == Some(&a.symbol)
            && receipt.amount.is_some()
    }) else {
        ensure!(preview, "ASSET_DISABLED");
        result["blocked"] = json!(true);
        return Ok(result);
    };
    let amount: BigDecimal = receipt
        .amount
        .as_deref()
        .context("INVALID_AMOUNT")?
        .parse()?;
    ensure!(
        amount > 0 && amount == BigDecimal::new(receipt.units.parse()?, i64::from(asset.decimals)),
        "TX_MISMATCH"
    );
    let rate = if let Pending::Priced(saved) = &pending {
        Some(saved.rate.clone())
    } else if order.fiat == asset.symbol {
        Some(BigDecimal::from(1))
    } else if request.get("rate").is_some() {
        Some(pricing::decimal(field(request, "rate")?, false)?.parse()?)
    } else {
        pricing::saved(db, &order.fiat, &asset.symbol)
            .await?
            .filter(|p| !p.stale)
            .map(|p| p.rate)
    };
    result["editable"] =
        json!(matches!(pending, Pending::Unpriced(_)) && order.fiat != asset.symbol);
    let Some(rate) = rate else {
        ensure!(preview, "RATE_UNAVAILABLE");
        return Ok(result);
    };
    let (quote, confirmed, balance_changed) = match pending {
        Pending::Priced(existing) => {
            // Priced receipts already contributed to the sweep balance on arrival.
            let quote = quotes::Entity::find_by_id(&existing.quote)
                .one(db)
                .await?
                .context("NOT_FOUND")?;
            ensure!(
                quote.order_id == order.id
                    && quote.address == receipt.address
                    && quote.asset == asset.id
                    && existing.amount == amount,
                "TX_MISMATCH"
            );
            let confirmed = transfers::Entity::update(transfers::ActiveModel {
                chain: Set(target.chain),
                tx: Set(target.tx),
                idx: Set(target.idx),
                status: Set("confirmed".into()),
                payment_accumulating: Set(order.kind == "payment" && order.status != "paid"),
                ..Default::default()
            })
            .exec(db)
            .await?;
            (quote, confirmed, false)
        }
        Pending::Unpriced(row) => {
            ensure!(
                row.address == receipt.address
                    && row.contract == asset.contract
                    && row.asset.as_ref() == Some(&asset.id)
                    && row.amount.as_ref() == Some(&amount),
                "TX_MISMATCH"
            );
            price_observation(db, &order, &asset, row, amount, rate, event.version).await?
        }
    };
    let accumulating = if confirmed.payment_accumulating {
        let met = accumulate_payment(db, &quote, &asset).await?;
        quotes::Entity::update(quotes::ActiveModel {
            id: Set(quote.id.clone()),
            payment_met: Set(met && quote.balance > 0),
            ..Default::default()
        })
        .exec_without_returning(db)
        .await?;
        !met
    } else {
        false
    };
    let credit = if order.kind == "deposit" {
        deposit_credit(db, &order, &quote.id, &asset.min_deposit).await?
    } else {
        None
    };
    let total = valuation::received(db, &order.id).await?;
    let settlement = settlement::settle(&order, total, false, credit);
    result["rate"] = json!(plain(&confirmed.rate));
    result["value"] = json!(plain(&confirmed.value));
    result["after"] = json!(plain(&settlement.total));
    result["credit"] = json!(settlement.credit.as_ref().map(plain));
    result["outcome"] = json!(settlement.outcome);
    result["accumulating"] = json!(accumulating);
    if preview {
        return Ok(result);
    }
    ensure!(request["preview"] == result, "REVIEW_CHANGED");
    settle_adjustment(db, &order, &quote, &asset, confirmed, settlement, event.id).await?;
    if balance_changed {
        events::append(
            db,
            Some(application),
            &order.id,
            Event::BalanceChanged {
                quote: &quote.id,
                balance: plain(&quote.balance),
                tx: target.tx,
            },
            Some(event.id),
        )
        .await?;
    }
    decision["preview"] = result;
    save_decision(db, key, &decision).await?;
    Ok(decision)
}

async fn save_decision(
    db: &DatabaseTransaction,
    (chain, tx, idx): (i32, Bytes32, i32),
    decision: &Value,
) -> Result<()> {
    transfers::Entity::update(transfers::ActiveModel {
        chain: Set(chain),
        tx: Set(tx),
        idx: Set(idx),
        resolution: Set(Some(decision.clone())),
        ..Default::default()
    })
    .exec_without_returning(db)
    .await?;
    Ok(())
}

// Observations have never been posted to the ledger. Move one to transfers
// atomically, retaining its immutable chain identity and the original event.
async fn price_observation(
    db: &DatabaseTransaction,
    order: &orders::Model,
    asset: &assets::Model,
    row: receiver_observations::Model,
    amount: BigDecimal,
    rate: BigDecimal,
    version: i64,
) -> Result<(quotes::Model, transfers::Model, bool)> {
    let mut quote = match routing::find_quote(db, row.address, &asset.id).await? {
        Some(q) => q,
        None => {
            // A manual price applies to one receipt, never to a later checkout.
            let native = order.kind == "deposit" && !order.mixed && asset.symbol == order.fiat;
            let expired = (!native).then(|| chrono::DateTime::UNIX_EPOCH.fixed_offset());
            quotes::Entity::insert(quotes::ActiveModel {
                id: Set(id("qte")),
                order_id: Set(order.id.clone()),
                address: Set(row.address),
                asset: Set(asset.id.clone()),
                issued: Set(row.observed),
                rate: Set(rate.clone()),
                source: Set(if native { "native" } else { "manual" }.into()),
                locked_until: Set(expired),
                accept_until: Set(expired),
                ..Default::default()
            })
            .exec_with_returning(db)
            .await?
        }
    };
    ensure!(quote.order_id == order.id, "TX_MISMATCH");
    let value = pricing::ledger_value(&amount, &rate);
    let usd = usd_value(db, &order.fiat, &asset.symbol, &amount, &value).await?;
    receiver_observations::Entity::delete_by_id((row.chain, row.tx, row.idx))
        .exec(db)
        .await?;
    let inserted = transfers::Entity::insert(transfers::ActiveModel {
        chain: Set(row.chain),
        tx: Set(row.tx),
        idx: Set(row.idx),
        quote: Set(quote.id.clone()),
        block: Set(row.block),
        units: Set(row.units),
        amount: Set(amount),
        value: Set(value),
        rate: Set(rate),
        usd_value: Set(usd),
        application_id: Set(row.application_id),
        status: Set("confirmed".into()),
        observed: Set(row.observed),
        payment_accumulating: Set(order.kind == "payment" && order.status != "paid"),
        ..Default::default()
    })
    .exec_with_returning(db)
    .await?;
    let changed = add_balance(db, &mut quote, asset, &inserted, version).await?;
    Ok((quote, inserted, changed))
}

async fn add_balance(
    db: &DatabaseTransaction,
    quote: &mut quotes::Model,
    asset: &assets::Model,
    transfer: &transfers::Model,
    version: i64,
) -> Result<bool> {
    use domain_events::Column as D;
    // A full sweep also collects unpriced tokens held at the same address.
    let swept = domain_events::Entity::find()
        .filter(D::Aggregate.eq(&quote.order_id))
        .filter(D::Version.gt(version))
        .filter(D::Kind.eq("balance.changed"))
        .filter(Expr::cust_with_values(
            "payload->>'quote' = $1 AND (payload->>'balance')::numeric = 0",
            [quote.id.clone()],
        ))
        .one(db)
        .await?;
    if swept.is_some() {
        return Ok(false);
    }
    if quote.balance == 0 {
        crate::blockchain::confirmations::bind_pending(db, quote, asset).await?;
    }
    let balance = &quote.balance + &transfer.amount;
    quotes::Entity::update(quotes::ActiveModel {
        id: Set(quote.id.clone()),
        balance: Set(balance.clone()),
        pending_since: Set(quote.pending_since.or(Some(transfer.observed))),
        last_received: Set(quote.last_received.max(Some(transfer.observed))),
        ..Default::default()
    })
    .exec_without_returning(db)
    .await?;
    quote.balance = balance;
    Ok(true)
}
