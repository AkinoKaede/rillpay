use crate::{
    App, chain, id, pricing,
    storage::{
        bytes::Address,
        entity::{
            assets, config, market, orders, quote_history, quotes, rates, receiver_networks,
            receivers,
        },
    },
};
use anyhow::{Context, Result};
use bigdecimal::BigDecimal;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use futures_util::future::join_all;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder, Set,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

type Time = DateTime<FixedOffset>;

// Only curated chain/contract pairs are interchangeable by symbol. A custom
// contract can be explicitly quoted or allowed by its own asset id.
static PRESETS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let catalog: Value = serde_json::from_str(include_str!("../../resources/asset-seeds.json"))
        .expect("asset catalog");
    catalog["assets"]
        .as_array()
        .expect("asset catalog entries")
        .iter()
        .map(|entry| {
            format!(
                "{}-{}",
                entry["chain_id"],
                entry["symbol"].as_str().expect("asset catalog symbol")
            )
        })
        .collect()
});

pub fn is_preset(value: &str) -> bool {
    PRESETS.contains(value)
}

pub fn is_asset_id(value: &str) -> bool {
    is_preset(value) || crate::shared::valid_id(value, &["ast"])
}

pub fn allowed(order: &orders::Model, asset: &assets::Model) -> bool {
    asset.enabled
        && !asset.archived
        && order.payment_options.as_ref().is_none_or(|ids| {
            ids.as_array()
                .is_some_and(|items| items.iter().any(|id| id == &asset.id))
        })
}

pub async fn selected_asset(
    db: &impl ConnectionTrait,
    order: &orders::Model,
) -> Result<Option<assets::Model>> {
    if !order.mixed
        && let Some(id) = &order.selected
    {
        let selected = assets::Entity::find_by_id(id)
            .one(db)
            .await?
            .context("NOT_FOUND")?;
        return Ok(Some(selected));
    }
    Ok(None)
}

pub fn matches_selection(
    order: &orders::Model,
    asset: &assets::Model,
    selected: Option<&assets::Model>,
) -> bool {
    (order.mixed || order.kind != "deposit" || asset.symbol == order.fiat)
        && selected.is_none_or(|chosen| equivalent(chosen, asset))
}

pub fn equivalent(a: &assets::Model, b: &assets::Model) -> bool {
    a.id == b.id || (a.symbol == b.symbol && PRESETS.contains(&a.id) && PRESETS.contains(&b.id))
}

// Preserve a price for unsolicited mixed payments without creating checkout
// options or fetching a new market price when scanning historical blocks.
async fn prices(app: &App, order: &orders::Model, chosen: &assets::Model) -> Result<Value> {
    let mut prices = json!({});
    let config = config::Entity::find_by_id(true)
        .one(&app.db)
        .await?
        .context("NO_CONFIG")?;
    let fixed: HashMap<_, _> = rates::Entity::find()
        .filter(rates::Column::Mode.eq(&config.mode))
        .filter(rates::Column::Fiat.eq(&order.fiat))
        .all(&app.db)
        .await?
        .into_iter()
        .map(|r| (r.coin, r.rate))
        .collect();
    let now = Utc::now();
    let market = market::Entity::find_by_id(&order.fiat)
        .one(&app.db)
        .await?
        .filter(|m| {
            config.mode == "auto" && m.updated + Duration::seconds(i64::from(config.ttl)) > now
        });
    for asset in assets::Entity::find()
        .filter(assets::Column::Enabled.eq(true))
        .filter(assets::Column::Archived.eq(false))
        .all(&app.db)
        .await?
    {
        if !allowed(order, &asset)
            || (!order.mixed && !equivalent(chosen, &asset))
            || (!PRESETS.contains(&asset.id)
                && order.payment_options.is_none()
                && chosen.id != asset.id)
        {
            continue;
        }
        if asset.symbol == order.fiat {
            prices[&asset.id] = json!({"rate":"1","source":"native"});
        } else if let Some(rate) = fixed.get(&asset.symbol) {
            prices[&asset.id] = json!({"rate":rate.to_plain_string(),"source":"fixed"});
        } else if let Some(rate) = market
            .as_ref()
            .and_then(|m| m.prices[&asset.symbol].as_str())
        {
            prices[&asset.id] = json!({"rate":rate,"source":"auto",
                "locked_until":(order.kind != "deposit").then(|| now + Duration::hours(2))});
        }
    }
    Ok(prices)
}

pub async fn registration(
    app: &App,
    order: &orders::Model,
    chosen: &assets::Model,
) -> Result<(Vec<(i32, Option<i64>)>, Value)> {
    let heads = join_all(app.networks.iter().filter(|net| net.runtime.running()).map(
        |network| async move {
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                chain::block_number(app, network.id),
            )
            .await;
            let height = result.ok().and_then(Result::ok);
            if height.is_none() {
                tracing::warn!(chain = network.id, "Receiver registration head unavailable");
            }
            (network.id, height)
        },
    ));
    let (heads, prices) = tokio::join!(heads, prices(app, order, chosen));
    Ok((heads, prices?))
}

pub async fn predates_registration(
    db: &DatabaseTransaction,
    address: Address,
    chain: i32,
    height: i64,
    observed: Time,
) -> Result<bool> {
    if let Some(head) = receiver_networks::Entity::find_by_id((address, chain))
        .one(db)
        .await?
        .and_then(|row| row.height)
    {
        return Ok(height <= head);
    }
    // Without a chain head, use the first disclosure, even after a network switch.
    let first = quotes::Entity::find()
        .filter(quotes::Column::Address.eq(address))
        .order_by_asc(quotes::Column::Issued)
        .one(db)
        .await?
        .context("NOT_FOUND")?;
    Ok(observed.timestamp() < first.issued.timestamp())
}

pub async fn asset_for(
    db: &impl ConnectionTrait,
    chain: i32,
    contract: alloy::primitives::Address,
) -> Result<Option<assets::Model>> {
    Ok(assets::Entity::find()
        .filter(assets::Column::Chain.eq(chain))
        .filter(assets::Column::Contract.eq(Address(contract)))
        .one(db)
        .await?)
}

pub async fn find_quote(
    db: &impl ConnectionTrait,
    address: Address,
    asset: &str,
) -> Result<Option<quotes::Model>> {
    Ok(quotes::Entity::find()
        .filter(quotes::Column::Address.eq(address))
        .filter(quotes::Column::Asset.eq(asset))
        .one(db)
        .await?)
}

pub async fn matching_quotes(
    db: &impl ConnectionTrait,
    order: &orders::Model,
    asset: &assets::Model,
) -> Result<Vec<quotes::Model>> {
    let previous = quotes::Entity::find()
        .filter(quotes::Column::OrderId.eq(&order.id))
        .filter(assets::Column::Symbol.eq(&asset.symbol))
        .order_by_desc(quotes::Column::Issued)
        .find_also_related(assets::Entity)
        .all(db)
        .await?;
    Ok(previous
        .into_iter()
        .filter_map(|(quote, other)| {
            other
                .as_ref()
                .is_some_and(|a| equivalent(a, asset))
                .then_some(quote)
        })
        .collect())
}

/// Refresh all equivalent payment addresses together under the order lock.
/// Quote IDs also own balances and sweep state, so only replace pricing fields.
pub async fn payment_price(
    db: &DatabaseTransaction,
    order: &orders::Model,
    asset: &assets::Model,
    proposed: (BigDecimal, String, Option<Time>),
) -> Result<(BigDecimal, String, Option<Time>)> {
    let previous = matching_quotes(db, order, asset).await?;
    let now = Utc::now().fixed_offset();
    // A concurrent request may already have renewed the price.
    let (rate, source, locked_until) = previous
        .iter()
        .find(|q| q.locked_until.is_none_or(|end| end > now))
        .map_or(proposed, |q| {
            (q.rate.clone(), q.source.clone(), q.locked_until)
        });
    anyhow::ensure!(locked_until.is_none_or(|end| end > now), "RATE_UNAVAILABLE");
    for q in previous {
        let Some(expired) = q.locked_until.filter(|end| *end <= now) else {
            continue;
        };
        quote_history::Entity::insert(quote_history::ActiveModel {
            quote: Set(q.id.clone()),
            replaced_at: Set(now),
            rate: Set(q.rate),
            source: Set(q.source),
            locked_until: Set(expired),
            accept_until: Set(q.accept_until.unwrap_or(expired).min(now)),
        })
        .exec_without_returning(db)
        .await?;
        quotes::Entity::update(quotes::ActiveModel {
            id: Set(q.id),
            rate: Set(rate.clone()),
            source: Set(source.clone()),
            locked_until: Set(locked_until),
            accept_until: Set(locked_until.map(|end| end + Duration::hours(1))),
            ..Default::default()
        })
        .exec(db)
        .await?;
    }
    Ok((rate, source, locked_until))
}

/// A block can be scanned long after a customer refreshed their quote.
/// The first replacement after the block closes the applicable price interval.
pub async fn historical_price(
    db: &DatabaseTransaction,
    order: &orders::Model,
    asset: &assets::Model,
    quote: &quotes::Model,
    observed: Time,
) -> Result<Option<quote_history::Model>> {
    // A direct transfer may create its first network-specific quote only at
    // confirmation. Its block still belongs to the shared price of that coin.
    let group = matching_quotes(db, order, asset).await?;
    Ok(quote_history::Entity::find()
        .filter(quote_history::Column::Quote.is_in(group.into_iter().map(|q| q.id)))
        .filter(quote_history::Column::ReplacedAt.gt(observed))
        .order_by_asc(quote_history::Column::ReplacedAt)
        .order_by_desc(quote_history::Column::Quote.eq(&quote.id))
        .one(db)
        .await?)
}

// Call under the order lock, only after the transfer reaches finality.
pub async fn direct_quote(
    db: &DatabaseTransaction,
    order: &orders::Model,
    receiver: &receivers::Model,
    asset: &assets::Model,
    observed: Time,
    current: Option<&pricing::Saved>,
) -> Result<Option<quotes::Model>> {
    let prior = matching_quotes(db, order, asset)
        .await?
        .into_iter()
        .find(|q| q.source != "manual");
    let (rate, source, locked_until) = if let Some(q) = prior {
        (q.rate, q.source, q.locked_until)
    } else if order.kind == "deposit"
        && !order.mixed
        && asset.symbol == order.fiat
        && PRESETS.contains(&asset.id)
    {
        (BigDecimal::from(1), "native".to_owned(), None)
    } else if let Some(latest) = current
        && (order.payment_options.is_some() || PRESETS.contains(&asset.id))
    {
        (latest.rate.clone(), latest.source.clone(), None)
    } else {
        let Some(snapshot) = receiver.prices.get(&asset.id) else {
            return Ok(None);
        };
        (
            crate::field(snapshot, "rate")?.parse()?,
            crate::field(snapshot, "source")?.to_owned(),
            serde_json::from_value::<Option<Time>>(snapshot["locked_until"].clone())?,
        )
    };
    let quote = quotes::Entity::insert(quotes::ActiveModel {
        id: Set(id("qte")),
        order_id: Set(order.id.clone()),
        address: Set(receiver.address),
        asset: Set(asset.id.clone()),
        issued: Set(observed),
        rate: Set(rate),
        source: Set(source),
        locked_until: Set(locked_until),
        accept_until: Set(locked_until.map(|t| t + Duration::hours(1))),
        ..Default::default()
    })
    .exec_with_returning(db)
    .await?;
    Ok(Some(quote))
}
