use super::{address_limits, history, receivers as routing};
use crate::{
    App, blockchain::settings, chain, client_ip::ClientIp, deposits, field, id, limits, networks,
    rates, storage,
};
use anyhow::{Context, Result, ensure};
use bigdecimal::{BigDecimal, RoundingMode};
use chrono::{Duration, Utc};
use sea_orm::{
    ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set, sea_query::OnConflict,
};
use sea_orm::{ConnectionTrait, TransactionTrait};
use serde_json::{Value, json};
use storage::bytes::{Address, Bytes32};
use storage::entity::{applications, assets, orders, quotes, receiver_networks, receivers};

pub fn connected(asset: &assets::Model, networks: Option<&networks::Networks>) -> bool {
    routing::is_asset_id(&asset.id)
        && networks.map_or_else(
            || networks::catalog_entry(asset.chain).is_some(),
            |active| active.contains(asset.chain),
        )
}
/// Asset options shown at once, and the most `payment_options` can hold.
const OPTIONS: u64 = 128;
/// Settled transfers a checkout shows next to the pending ones.
const RECENT: usize = 5;

pub async fn payment(app: &App, token: &str) -> Result<Option<orders::Model>> {
    Ok(orders::Entity::find()
        .filter(orders::Column::Kind.eq("payment"))
        .filter(orders::Column::Token.eq(token))
        .one(&app.db)
        .await?)
}

pub async fn find(app: &App, token: &str) -> Result<orders::Model> {
    let order = payment(app, token).await?.context("NOT_FOUND")?;
    super::orders::require_enabled(&app.db, &order.application_id).await?;
    Ok(order)
}

/// Read the confirmed total and the pending rows on the same side of settlement.
pub async fn snapshot_for_order(
    app: &App,
    application_id: &str,
    id: &str,
) -> Result<(orders::Model, Vec<Value>)> {
    let tx = app.db.begin().await?;
    let snapshot = locked_snapshot(&tx, application_id, id).await?;
    tx.commit().await?;
    Ok(snapshot)
}

async fn locked_snapshot(
    tx: &sea_orm::DatabaseTransaction,
    application_id: &str,
    id: &str,
) -> Result<(orders::Model, Vec<Value>)> {
    let order = orders::Entity::find_by_id(id)
        .filter(orders::Column::ApplicationId.eq(application_id))
        .lock_shared()
        .one(tx)
        .await?
        .context("NOT_FOUND")?;
    let pending = crate::blockchain::confirmations::pending(tx, id).await?;
    Ok((order, pending))
}

/// The catalog and checkout queries order assets by chain. A slow chain only
/// hides its own options while the other registries remain usable.
pub async fn available_assets(app: &App, mut assets: Vec<assets::Model>) -> Vec<assets::Model> {
    assets.retain(|a| connected(a, Some(&app.networks)) && app.networks.running(a.chain));
    let groups = assets.chunk_by(|a, b| a.chain == b.chain);
    let checks = groups.map(|rows| async move {
        let chain = rows[0].chain;
        let tokens = rows.iter().map(|row| row.contract.0).collect();
        match tokio::time::timeout(
            std::time::Duration::from_secs(2),
            chain::availability(app, chain, tokens),
        )
        .await
        {
            Ok(Ok(flags)) => flags,
            _ => {
                tracing::warn!(chain, "Unable to check registry availability");
                vec![false; rows.len()]
            }
        }
    });
    let flags = futures_util::future::join_all(checks).await;
    assets
        .into_iter()
        .zip(flags.into_iter().flatten())
        .filter_map(|(asset, active)| active.then_some(asset))
        .collect()
}

/// Assets the customer can choose for this order.
pub async fn options(app: &App, order: &orders::Model) -> Result<Vec<assets::Model>> {
    let db = &app.db;
    let mut options = assets::Entity::find()
        .filter(assets::Column::Enabled.eq(true))
        .filter(assets::Column::Archived.eq(false));
    if let Some(allowed) = &order.payment_options {
        let ids: Vec<String> = serde_json::from_value(allowed.clone())?;
        options = options.filter(assets::Column::Id.is_in(ids));
    }
    let selected = routing::selected_asset(db, order).await?;
    if !order.mixed && order.kind == "deposit" {
        options = options.filter(assets::Column::Symbol.eq(&order.fiat));
    } else if let Some(chosen) = &selected {
        options = options.filter(assets::Column::Symbol.eq(&chosen.symbol));
    }
    let accepting = settings::accepting(db, Some(&app.networks)).await?;
    // A paused network keeps the payments that already show an address on it.
    // Hiding one would leave the customer without the address or amount.
    let quoted = if order.kind == "payment" {
        quotes::Entity::find()
            .filter(quotes::Column::OrderId.eq(&order.id))
            .select_only()
            .column(quotes::Column::Asset)
            .into_tuple::<String>()
            .all(db)
            .await?
    } else {
        Vec::new()
    };
    let mut available = options
        .order_by_asc(assets::Column::Chain)
        .order_by_asc(assets::Column::Contract)
        .limit(OPTIONS)
        .all(db)
        .await?;
    available.retain(|a| accepting.contains(&a.chain) || quoted.contains(&a.id));
    Ok(available_assets(app, available)
        .await
        .into_iter()
        .filter(|asset| routing::matches_selection(order, asset, selected.as_ref()))
        .collect())
}

/// Amounts of one order in the asset of a quote.
struct Target {
    /// Payment amount or deposit minimum.
    total: BigDecimal,
    /// What is missing to reach `total`.
    remaining: BigDecimal,
    accumulated: BigDecimal,
    minimum_gap: BigDecimal,
    excess: BigDecimal,
}

impl Target {
    async fn load(
        db: &impl ConnectionTrait,
        order: &orders::Model,
        asset: &assets::Model,
        quote: &quotes::Model,
    ) -> Result<Self> {
        // Selection and price lookup can precede a concurrent minimum edit.
        let asset = &assets::Entity::find_by_id(&asset.id)
            .one(db)
            .await?
            .context("NOT_FOUND")?;
        let selected = routing::selected_asset(db, order).await?;
        ensure!(
            routing::allowed(order, asset)
                && routing::matches_selection(order, asset, selected.as_ref()),
            "ASSET_DISABLED"
        );
        let rate = &quote.rate;
        let accumulated = deposits::pending_tokens(db, &quote.id, &order.kind).await?;
        let minimum_gap = (&asset.min_deposit - &accumulated).max(BigDecimal::from(0));
        if order.kind == "deposit" {
            return Ok(Self {
                total: asset.min_deposit.clone(),
                remaining: minimum_gap.clone(),
                accumulated,
                minimum_gap,
                excess: BigDecimal::from(0),
            });
        }
        let met = quotes::Entity::find_by_id(&quote.id)
            .select_only()
            .column(quotes::Column::PaymentMet)
            .into_tuple::<bool>()
            .one(db)
            .await?
            .context("NOT_FOUND")?;
        let minimum_gap = if met {
            BigDecimal::from(0)
        } else {
            minimum_gap
        };
        let balance = crate::ledger::valuation::payment_balance(
            db,
            &order.id,
            &quote.id,
            &order.amount,
            rate,
        )
        .await?;
        let due = balance
            .clone()
            .max(BigDecimal::from(0))
            .with_scale_round(asset.decimals.into(), RoundingMode::Ceiling);
        let excess = if due < minimum_gap {
            ((&minimum_gap - balance) / rate)
                .with_scale_round(30, RoundingMode::HalfEven)
                .max(BigDecimal::from(0))
        } else {
            BigDecimal::from(0)
        };
        Ok(Self {
            remaining: due.max(minimum_gap.clone()),
            total: asset.min_deposit.clone(),
            accumulated,
            minimum_gap,
            excess,
        })
    }
}

/// Pending transfers in another asset have no confirmed conversion rate yet.
fn payment_due(
    remaining: &BigDecimal,
    asset: &assets::Model,
    address: Address,
    pending: &[Value],
) -> Result<(String, bool)> {
    let mut due = remaining.clone();
    let mut other = false;
    let contract = json!(asset.contract);
    for transfer in pending {
        if transfer["chain_id"] == asset.chain
            && transfer["contract"] == contract
            && transfer["address"] == json!(address)
        {
            due -= field(transfer, "amount")?.parse::<BigDecimal>()?;
        } else {
            other = true;
        }
    }
    Ok((due.max(0.into()).normalized().to_plain_string(), other))
}

pub async fn checkout(app: &App, token: &str, d: &Value, ip: ClientIp) -> Result<Value> {
    let order = find(app, token).await?;
    details(app, order, d, Some(ip)).await
}

pub async fn details(
    app: &App,
    order: orders::Model,
    d: &Value,
    ip: Option<ClientIp>,
) -> Result<Value> {
    let application = applications::Entity::find_by_id(&order.application_id)
        .one(&app.db)
        .await?
        .context("NOT_FOUND")?;
    ensure!(application.enabled, "APPLICATION_DISABLED");
    let assets = options(app, &order).await?;
    let choice = d["asset"].as_str().or_else(|| {
        if d["auto_select"] == true && assets.len() == 1 {
            Some(assets[0].id.as_str())
        } else {
            None
        }
    });
    let selected = if order.status == "open"
        && let Some(id) = choice
    {
        let asset = assets
            .iter()
            .find(|a| a.id == id)
            .context("ASSET_DISABLED")?;
        let quote = issue(
            app,
            &order,
            asset,
            slot(d)?,
            ip.map(ClientIp::network).as_deref(),
            d["refresh_quote"] == true,
        )
        .await?;
        Some((asset, quote))
    } else {
        None
    };
    let tx = app.db.begin().await?;
    let (order, pending) = locked_snapshot(&tx, &order.application_id, &order.id).await?;
    let status = &order.status;
    let quote = if status == "open"
        && let Some((asset, quote)) = selected
    {
        let deposit = order.kind == "deposit";
        let Target {
            total,
            remaining,
            accumulated,
            minimum_gap,
            excess,
        } = Target::load(&tx, &order, asset, &quote).await?;
        let due = if deposit && remaining == 0 {
            &total
        } else {
            &remaining
        };
        let (amount_to_send, other_pending) =
            payment_due(&remaining, asset, quote.address, &pending)?;
        json!({
            "id":quote.id, "address":quote.address, "asset":asset.id,
            "rate":quote.rate.normalized().to_plain_string(), "source":quote.source,
            "locked_until":quote.locked_until, "expired":quote.locked_until.is_some_and(|v|v<=Utc::now()),
            "due":due.normalized().to_plain_string(), "units":due.with_scale(asset.decimals.into()).as_bigint_and_exponent().0.to_string(),
            "amount_to_send":amount_to_send, "other_pending":other_pending,
            "accumulated":accumulated.normalized().to_plain_string(),
            "minimum":total.normalized().to_plain_string(),
            "remaining":minimum_gap.normalized().to_plain_string(),
            "excess":excess.normalized().to_plain_string()
        })
    } else {
        Value::Null
    };
    let rows = address_limits::slots(&tx, &order.id).await?;
    let next_address_at = address_limits::next_time(&rows).filter(|t| *t > Utc::now());
    let slots = rows
        .into_iter()
        .map(|r| json!({"slot":r.slot,"address":r.address}))
        .collect::<Vec<_>>();
    let remaining = (&order.amount - &order.paid)
        .max(BigDecimal::from(0))
        .normalized()
        .to_plain_string();
    let mut public = json!({"id":order.id,"kind":order.kind,"fiat":order.fiat,"amount":order.amount.to_plain_string(),"remaining":remaining,"tolerance":order.tolerance.to_plain_string(),"mixed":order.mixed,"pending":(&order.paid - &order.credited).normalized().to_plain_string(),"paid":order.paid.normalized().to_plain_string(),"credited":order.credited.normalized().to_plain_string(),"status":status,"name":application.name});
    public["expires_at"] = json!(order.expires_at);
    public["expired"] = json!(order.expires_at.is_some_and(|end| end <= Utc::now()));
    if status == "paid"
        && let Some(url) = &order.redirect_url
    {
        public["redirect_url"] = json!(url);
    }
    // A payment stays visible after it confirms.
    let mut recent = history::page(&tx, &order, None).await?.transactions;
    tx.commit().await?;
    recent.retain(|entry| entry.status == "confirmed");
    recent.truncate(RECENT);
    Ok(
        json!({"live":app.networks.live,"order":public,"assets":assets,"quote":quote,"slots":slots,
            "address_limit":address_limits::maximum(&order.kind),"next_address_at":next_address_at,
            "pending_transactions":pending,
            "recent_transactions":recent}),
    )
}

/// Address where the customer sends one asset.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct PaymentAddress {
    /// `RillPay` ID of the payment or deposit account.
    #[schema(example = "dep_4HtNK2wP9xCv7rFm5SqB3yAd")]
    id: String,
    #[schema(example = 1)]
    slot: i32,
    /// Show this address and its QR code.
    #[schema(value_type = String, example = "0x3f5CE5FBFe3E9af3971dD833D26bA9b5C936f0bE")]
    address: Address,
    #[schema(example = 8453)]
    chain_id: i32,
    #[schema(example = "USDC")]
    token: String,
    /// Token contract. The zero address stands for the native token.
    #[schema(value_type = String, example = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913")]
    contract: Address,
    #[schema(example = 6)]
    decimals: i32,
    /// Tokens needed to complete the payment and meet this minimum, before pending transfers. Null for deposit accounts, which accept any amount.
    #[schema(required, example = json!(null))]
    amount_due: Option<String>,
    /// Payment amount after subtracting pending transfers to this address on this chain and contract.
    /// Zero means wait for confirmations. Null for deposits.
    #[schema(required, example = "0.0125")]
    amount_to_send: Option<String>,
    /// Pending transfers at another address, contract or network could lower the payment amount.
    other_pending: bool,
    /// Expected overpayment in order currency if meeting this minimum exceeds the order balance.
    #[schema(example = "0")]
    excess: String,
    /// Minimum in token units for this address, chain and contract.
    #[schema(required, example = "10")]
    minimum: String,
    /// Confirmed tokens waiting for credit at this address on this chain and contract.
    #[schema(required, example = "0")]
    accumulated: String,
    /// Additional tokens to reach this address minimum, separate from the order balance.
    #[schema(required, example = "10")]
    remaining: String,
    /// Amount of `token` that equals one unit of the order currency. For deposit accounts
    /// this is the current rate. Each deposit uses the rate when it is confirmed.
    #[schema(example = "1")]
    rate: String,
    /// When the payment rate lock ends. Request the same `slot` again after expiry.
    /// Null for fixed payments and for deposits, whose rates can change.
    #[schema(required, value_type = Option<String>, format = DateTime, example = json!(null))]
    rate_locked_until: Option<chrono::DateTime<Utc>>,
}

/// Same address as the hosted checkout shows for this asset and slot.
pub async fn address(app: &App, order: &orders::Model, d: &Value) -> Result<PaymentAddress> {
    ensure!(order.status == "open", "CLOSED");
    let chain = d["chain_id"].as_i64().context("INVALID_CHAIN")?;
    let token = rates::code(field(d, "token")?)?;
    let contract = match &d["contract"] {
        Value::Null => None,
        text => Some(
            text.as_str()
                .and_then(|text| text.parse::<Address>().ok())
                .context("INVALID_ADDRESS")?,
        ),
    };
    let slot = slot(d)?;
    let options = options(app, order).await?;
    let mut matches = options.iter().filter(|a| {
        i64::from(a.chain) == chain
            && a.symbol == token
            && contract.is_none_or(|contract| contract == a.contract)
    });
    let asset = matches.next().context("ASSET_DISABLED")?;
    ensure!(matches.next().is_none(), "AMBIGUOUS_ASSET");
    // A supplied address can only charge this application's own customer quota.
    let network = ClientIp::reported(&d["client_ip"])?
        .map(|ip| format!("reported:{}:{}", order.application_id, ip.network()));
    assign(app, order, asset, slot, network.as_deref()).await
}

/// The caller selects an eligible asset from this account's options.
pub async fn assign(
    app: &App,
    order: &orders::Model,
    asset: &assets::Model,
    slot: i32,
    network: Option<&str>,
) -> Result<PaymentAddress> {
    let quote = issue(app, order, asset, slot, network, true).await?;
    let deposit = order.kind == "deposit";
    let tx = app.db.begin().await?;
    let (current, pending) = locked_snapshot(&tx, &order.application_id, &order.id).await?;
    ensure!(current.status == "open", "CLOSED");
    let Target {
        total,
        remaining,
        accumulated,
        minimum_gap,
        excess,
    } = Target::load(&tx, &current, asset, &quote).await?;
    tx.commit().await?;
    let (amount_to_send, other_pending) = if deposit {
        (None, false)
    } else {
        let (send, other) = payment_due(&remaining, asset, quote.address, &pending)?;
        (Some(send), other)
    };
    let plain = |value: &BigDecimal| value.normalized().to_plain_string();
    Ok(PaymentAddress {
        id: order.id.clone(),
        slot,
        address: quote.address,
        chain_id: asset.chain,
        token: asset.symbol.clone(),
        contract: asset.contract,
        decimals: asset.decimals,
        amount_to_send,
        other_pending,
        amount_due: (!deposit).then(|| plain(&remaining)),
        accumulated: plain(&accumulated),
        excess: plain(&excess),
        minimum: plain(&total),
        remaining: plain(&minimum_gap),
        rate: plain(&quote.rate),
        rate_locked_until: quote.locked_until.map(|end| end.to_utc()),
    })
}

pub fn slot(d: &Value) -> Result<i32> {
    match &d["slot"] {
        Value::Null => Ok(1),
        slot => slot
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .context("INVALID_SLOT"),
    }
}

async fn snapshot(
    app: &App,
    order: &orders::Model,
    asset: &assets::Model,
) -> Result<(
    BigDecimal,
    String,
    Option<chrono::DateTime<chrono::FixedOffset>>,
)> {
    if order.kind == "deposit" && !order.mixed {
        return Ok((1.into(), "native".into(), None));
    }
    // A payment shares one active price across addresses and networks.
    if order.kind == "payment"
        && let Some(q) = routing::matching_quotes(&app.db, order, asset)
            .await?
            .into_iter()
            .find(|q| q.locked_until.is_none_or(|end| end > Utc::now()))
    {
        return Ok((q.rate, q.source, q.locked_until));
    }
    let price = rates::price(app, &order.fiat, &asset.symbol, deposits::converts(order)).await?;
    let until = (price.source == "auto" && order.kind != "deposit")
        .then(|| (Utc::now() + Duration::hours(2)).fixed_offset());
    Ok((price.rate, price.source, until))
}

async fn issue(
    app: &App,
    order: &orders::Model,
    asset: &assets::Model,
    slot: i32,
    client: Option<&str>,
    refresh_quote: bool,
) -> Result<quotes::Model> {
    let rows = address_limits::slots(&app.db, &order.id).await?;
    let existing = address_limits::resolve(&rows, &order.kind, slot)?;
    let client = client.filter(|_| slot > 1);
    ensure!(
        chain::available(app, asset.chain, asset.contract.0).await?,
        "ASSET_DISABLED"
    );
    chain::check_destinations(app, asset.chain).await?;
    if let Some(receiver) = &existing {
        ensure!(
            receiver.address == chain::predict(app, receiver.salt)?,
            "ADDRESS_MISMATCH"
        );
        if let Some(mut q) = routing::find_quote(&app.db, receiver.address, &asset.id).await? {
            if deposits::converts(order) {
                (q.rate, q.source, q.locked_until) = snapshot(app, order, asset).await?;
            }
            if q.source != "manual"
                && (!refresh_quote || q.locked_until.is_none_or(|end| end > Utc::now()))
            {
                return Ok(q);
            }
        }
    }
    // A paused network only shows what it has already issued.
    ensure!(
        settings::accepting(&app.db, Some(&app.networks))
            .await?
            .contains(&asset.chain),
        "ASSET_DISABLED"
    );
    if existing.is_none() {
        limits::addresses(app, &order.application_id, client, false).await?;
    }
    limits::minute(app, &format!("issue:{}", order.id), 40).await?;
    let price = snapshot(app, order, asset).await?;
    let new_receiver = if existing.is_none() {
        let salt = Bytes32(rand::random::<[u8; 32]>().into());
        let predicted = chain::predict(app, salt)?;
        let registration = routing::registration(app, order, asset).await?;
        Some((predicted, salt, registration))
    } else {
        None
    };
    let tx = app.db.begin().await?;
    let current = orders::Entity::find_by_id(&order.id)
        .lock_exclusive()
        .one(&tx)
        .await?
        .context("NOT_FOUND")?;
    ensure!(current.status == "open", "CLOSED");
    // The network may have been paused while the price was read.
    ensure!(
        settings::accepting(&tx, Some(&app.networks))
            .await?
            .contains(&asset.chain),
        "ASSET_DISABLED"
    );
    let selected = routing::selected_asset(&tx, &current).await?;
    ensure!(
        routing::matches_selection(&current, asset, selected.as_ref()),
        "ASSET_DISABLED"
    );
    let rows = address_limits::slots(&tx, &order.id).await?;
    let existing = address_limits::resolve(&rows, &order.kind, slot)?;
    let creating = existing.is_none();
    let address = if let Some(r) = existing {
        ensure!(
            r.address == chain::predict(app, r.salt)?,
            "ADDRESS_MISMATCH"
        );
        r.address
    } else {
        let (predicted, salt, (heads, prices)) = new_receiver.context("ADDRESS_MISMATCH")?;
        receivers::Entity::insert(receivers::ActiveModel {
            prices: Set(prices),
            address: Set(predicted),
            order_id: Set(order.id.clone()),
            slot: Set(slot),
            salt: Set(salt),
            ..Default::default()
        })
        .exec(&tx)
        .await?;
        receiver_networks::Entity::insert_many(heads.into_iter().map(|(chain, height)| {
            receiver_networks::ActiveModel {
                address: Set(predicted),
                chain: Set(chain),
                height: Set(height),
            }
        }))
        .exec_without_returning(&tx)
        .await?;
        predicted
    };
    let (rate, source, locked_until) = if current.kind == "payment" {
        routing::payment_price(&tx, &current, asset, price).await?
    } else {
        price
    };
    let record = quotes::ActiveModel {
        id: Set(id("qte")),
        address: Set(address),
        order_id: Set(order.id.clone()),
        asset: Set(asset.id.clone()),
        rate: Set(rate),
        source: Set(source),
        locked_until: Set(locked_until),
        accept_until: Set(locked_until.map(|t| t + Duration::hours(1))),
        ..Default::default()
    };
    quotes::Entity::insert(record)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(&tx)
        .await?;
    let result = routing::find_quote(&tx, address, &asset.id)
        .await?
        .context("NOT_FOUND")?;
    // Only the request that actually inserted the receiver charges both windows.
    if creating {
        limits::addresses(app, &order.application_id, client, true).await?;
    }
    tx.commit().await?;
    Ok(result)
}
