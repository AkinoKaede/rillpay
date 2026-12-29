use super::overview::overview;
use crate::events::{self, Event};
use crate::payments::orders::create;
use crate::types::{ApplicationId, AuthUser, Role};
use crate::{App, ErrorCode, chain, client_ip, field, id, key, rates, storage, sweeps};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use casbin::CoreApi;
use rates::{code, decimal};
use redis::AsyncCommands;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect, Set,
    TransactionTrait, sea_query::OnConflict,
};
use serde::Deserialize;
use serde_json::{Value, json};
use storage::bytes::Address;
use storage::entity::{applications, assets, audit, config, orders, rates as fixed};

#[derive(Deserialize)]
struct ChainPayload {
    chain: i32,
}

#[derive(Deserialize)]
struct DestinationsPayload {
    chain: i32,
    #[serde(default)]
    refresh: bool,
}

#[derive(Deserialize)]
struct IdPayload {
    id: String,
}

#[derive(Deserialize)]
struct SweepPayload {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct InvitePayload {
    role: Role,
}

#[derive(Deserialize)]
struct CreateApplicationPayload {
    name: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum KeyScope {
    Api,
    Webhook,
}

#[derive(Deserialize)]
struct KeysPayload {
    replace: Option<KeyScope>,
}

fn present<'de, T, D>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct SweepSettingsPayload {
    auto_sweep: bool,
    #[serde(default)]
    sweep_currency: Option<String>,
    #[serde(default, deserialize_with = "present")]
    threshold: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    large_threshold: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    batch_trigger: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    max_wait_hours: Option<Option<i64>>,
    fee_bps: i64,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PricingMode {
    Auto,
    Fixed,
}

impl PricingMode {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fixed => "fixed",
        }
    }
}

#[derive(Deserialize)]
struct ModePayload {
    mode: PricingMode,
    #[serde(default = "default_rate_ttl")]
    ttl: i64,
}

const fn default_rate_ttl() -> i64 {
    300
}

#[derive(Deserialize)]
struct RatePayload {
    mode: Option<String>,
    fiat: String,
    coin: String,
    rate: Option<String>,
}

#[derive(Deserialize)]
struct AssetMinimumPayload {
    id: String,
    amount: String,
}

#[derive(Deserialize)]
struct AssetTogglePayload {
    id: String,
    #[serde(default)]
    enabled: bool,
}

#[derive(Deserialize)]
struct AddAssetPayload {
    chain: i32,
    contract: String,
    symbol: String,
    min_deposit: Option<String>,
}

fn parse<T: for<'de> Deserialize<'de>>(d: &Value, code: ErrorCode) -> Result<T> {
    serde_json::from_value(d.clone()).map_err(|_| code.into())
}

fn asset_minimum(input: &str, decimals: i32) -> Result<bigdecimal::BigDecimal> {
    let value = decimal(input, true)?
        .parse::<bigdecimal::BigDecimal>()?
        .normalized();
    ensure!(
        value.fractional_digit_count() <= i64::from(decimals),
        ErrorCode::InvalidAmount
    );
    Ok(value)
}

fn validate_target_id(action: &str, value: &str) -> bool {
    match action {
        "deposit-address" | "cancel" | "review-preview" | "review-payment" => {
            crate::shared::is_order_id(value)
        }
        "sweep" | "simulate" => crate::shared::valid_id(value, &["qte"]),
        "retry-webhook" => crate::shared::valid_id(value, &["evt"]),
        "asset" | "remove-asset" | "asset-minimum" => {
            crate::payments::receivers::is_asset_id(value)
        }
        _ => true,
    }
}

pub async fn admin(app: &App, user: &AuthUser, action: &str, d: &Value) -> Result<Value> {
    let application_id = d["application_id"]
        .as_str()
        .or(user.application_id.as_deref())
        .unwrap_or(crate::shared::DEFAULT_APPLICATION);
    let application_id = ApplicationId::parse(application_id)?;
    let application_id = application_id.as_str();
    let name = user.name.as_str();
    ensure!(
        app.policy
            .enforce((user.role.as_str(), user.scope(), application_id, action))?,
        ErrorCode::Forbidden
    );
    if let Some(value) = d["id"].as_str() {
        ensure!(validate_target_id(action, value), ErrorCode::NotFound);
    }
    // Lists stay readable, and settings and keys stay editable so an owner can turn it back on.
    if matches!(
        action,
        "create" | "deposit-address" | "cancel" | "sweep" | "simulate" | "retry-webhook"
    ) {
        crate::payments::orders::require_enabled(&app.db, application_id).await?;
    }
    match action {
        "review-preview" | "review-payment" => {
            let tx = app.db.begin().await?;
            let application = applications::Entity::find_by_id(application_id)
                .lock_shared()
                .one(&tx)
                .await?
                .context(ErrorCode::NotFound)?;
            ensure!(application.enabled, ErrorCode::ApplicationDisabled);
            let preview = action == "review-preview";
            let result =
                crate::ledger::review::resolve(&tx, application_id, name, d, preview).await?;
            if preview {
                tx.rollback().await?;
            } else {
                audit::Entity::insert(audit::ActiveModel {
                    actor: Set(name.into()),
                    action: Set(action.into()),
                    detail: Set(json!({
                        "application_id": application_id,
                        "id": d["id"],
                        "chain": d["chain"],
                        "tx": d["tx"],
                        "idx": d["idx"],
                        "decision": d["decision"],
                        "resolution": result,
                    })),
                    ..Default::default()
                })
                .exec_without_returning(&tx)
                .await?;
                tx.commit().await?;
            }
            return Ok(result);
        }
        "dashboard" => return super::dashboard::summary(app, application_id, d).await,
        "deposit-address" => {
            let payload: IdPayload = parse(d, ErrorCode::InvalidInput)?;
            let order = orders::Entity::find_by_id(payload.id)
                .filter(orders::Column::ApplicationId.eq(application_id))
                .filter(orders::Column::Kind.eq("deposit"))
                .one(&app.db)
                .await?
                .context(ErrorCode::NotFound)?;
            return crate::hosted::details(app, order, d, None).await;
        }
        "addresses" => return super::addresses::list(app, application_id, d).await,
        "destinations" => {
            let payload: DestinationsPayload = parse(d, ErrorCode::InvalidChain)?;
            ensure!(app.networks.running(payload.chain), ErrorCode::InvalidChain);
            return chain::destinations(app, payload.chain, payload.refresh).await;
        }
        "gas-wallets" => return sweeps::wallets::balances(app, d).await,
        op if op.starts_with("rpc-") => {
            return super::rpc_admin::admin(app, name, op, d).await;
        }
        "overview" => return overview(app, user, application_id, d).await,
        "create" => {
            let tx = app.db.begin().await?;
            let order = create(&tx, &app.origin, Some(&app.networks), application_id, d).await?;
            tx.commit().await?;
            return Ok(order);
        }
        "webhooks" => return crate::webhooks::history(&app.db, application_id, d).await,
        "simulate" => return crate::payments::simulate::simulate(app, application_id, d).await,
        "sweep" => {
            let payload: SweepPayload = parse(d, ErrorCode::InvalidInput)?;
            return match (payload.id, payload.ids) {
                (Some(id), None) => {
                    let id = id.trim();
                    ensure!(!id.is_empty(), ErrorCode::InvalidInput);
                    sweeps::manual(app, application_id, id).await
                }
                (None, Some(ids)) => {
                    let mut seen = std::collections::HashSet::with_capacity(ids.len());
                    let mut unique = Vec::with_capacity(ids.len());
                    for raw in ids {
                        let trimmed = raw.trim();
                        ensure!(
                            crate::shared::valid_id(trimmed, &["qte"]),
                            ErrorCode::InvalidInput
                        );
                        if seen.insert(trimmed.to_owned()) {
                            unique.push(trimmed.to_owned());
                        }
                    }
                    ensure!(
                        !unique.is_empty() && unique.len() <= 100,
                        ErrorCode::InvalidInput
                    );
                    sweeps::manual_batch(app, application_id, &unique).await
                }
                _ => bail!(ErrorCode::InvalidInput),
            };
        }
        "invite" => {
            let payload: InvitePayload = parse(d, ErrorCode::InvalidRole)?;
            ensure!(
                matches!(payload.role, Role::Operator | Role::Viewer),
                ErrorCode::InvalidRole
            );
            let token = key();
            let _: () = app
                .auth
                .clone()
                .set_ex(format!("invite:{token}"), d.to_string(), 86400)
                .await?;
            return Ok(json!({"url": format!("{}/?invite={token}", app.origin)}));
        }
        _ => {}
    }

    let tx;
    let mut result = json!({});
    match action {
        "applications" => {
            let payload: CreateApplicationPayload = parse(d, ErrorCode::InvalidInput)?;
            let name = payload.name.trim();
            ensure!(
                !name.is_empty() && name.len() <= 1024,
                ErrorCode::InvalidInput
            );
            let application_id = id("app");
            tx = app.db.begin().await?;
            applications::Entity::insert(applications::ActiveModel {
                id: Set(application_id.clone()),
                name: Set(name.into()),
                ..Default::default()
            })
            .exec(&tx)
            .await?;
            result = json!({"id": application_id});
        }
        "keys" => {
            // Without `replace`, both secrets are new. Each has its own users, so
            // replacing one must not break the other.
            let payload: KeysPayload = if d.get("replace").is_some_and(Value::is_null) {
                bail!(ErrorCode::InvalidInput);
            } else {
                parse(d, ErrorCode::InvalidInput)?
            };
            let (api, hook) = match payload.replace {
                None => (true, true),
                Some(KeyScope::Api) => (true, false),
                Some(KeyScope::Webhook) => (false, true),
            };
            let secret = || STANDARD.encode(rand::random::<[u8; 32]>());
            let api = api.then(secret);
            let hook = hook.then(|| format!("whsec_{}", secret()));
            tx = app.db.begin().await?;
            applications::ActiveModel {
                id: Set(application_id.into()),
                api_key: api.clone().map_or(sea_orm::NotSet, |v| Set(Some(v))),
                hook_key: hook.clone().map_or(sea_orm::NotSet, |v| Set(Some(v))),
                ..Default::default()
            }
            .update(&tx)
            .await?;
            if let Some(secret) = api {
                result["keyid"] = json!(application_id);
                result["secret"] = json!(secret);
            }
            if let Some(secret) = hook {
                result["webhookSecret"] = json!(secret);
            }
        }
        "sweep-settings" => {
            let fee = d["fee_bps"].as_i64().context(ErrorCode::InvalidAmount)?;
            ensure!((1..=10000).contains(&fee), ErrorCode::InvalidAmount);
            let payload: SweepSettingsPayload = parse(d, ErrorCode::InvalidInput)?;
            let sweep_currency = payload
                .sweep_currency
                .as_deref()
                .map(|value| code(value.trim()))
                .transpose()?;
            let parse_amount = |value: Option<String>| -> Result<Option<bigdecimal::BigDecimal>> {
                value
                    .map(|raw| Ok(decimal(raw.trim(), false)?.parse()?))
                    .transpose()
            };
            let parse_range = |value: Option<i64>, max: i32| -> Result<Option<i32>> {
                value
                    .map(|n| {
                        ensure!((1..=i64::from(max)).contains(&n), ErrorCode::InvalidAmount);
                        Ok(n as i32)
                    })
                    .transpose()
            };
            let next_threshold = payload.threshold.map(parse_amount).transpose()?;
            let next_large = payload.large_threshold.map(parse_amount).transpose()?;
            let next_batch = payload
                .batch_trigger
                .map(|value| parse_range(value, sweeps::candidates::MAX_BATCH_TRIGGER))
                .transpose()?;
            let next_wait = payload
                .max_wait_hours
                .map(|value| parse_range(value, sweeps::candidates::MAX_WAIT_HOURS))
                .transpose()?;
            tx = app.db.begin().await?;
            let current = config::Entity::find_by_id(true)
                .one(&tx)
                .await?
                .context("NO_CONFIG")?;
            let threshold = next_threshold.unwrap_or(current.threshold);
            let large_threshold = next_large.unwrap_or(current.large_threshold);
            let batch_trigger = next_batch.unwrap_or(current.batch_trigger);
            let max_wait_hours = next_wait.unwrap_or(current.max_wait_hours);
            ensure!(
                !payload.auto_sweep
                    || threshold.is_some()
                    || large_threshold.is_some()
                    || batch_trigger.is_some()
                    || max_wait_hours.is_some(),
                ErrorCode::InvalidInput
            );
            config::ActiveModel {
                id: Set(true),
                auto_sweep: Set(payload.auto_sweep),
                sweep_currency: Set(sweep_currency.unwrap_or(current.sweep_currency)),
                threshold: Set(threshold),
                large_threshold: Set(large_threshold),
                batch_trigger: Set(batch_trigger),
                max_wait_hours: Set(max_wait_hours),
                fee_bps: Set(payload.fee_bps as i32),
                ..Default::default()
            }
            .update(&tx)
            .await?;
            events::append(&tx, None, "sweeps", Event::SweepSettingsChanged, None).await?;
        }
        "settings" => {
            tx = app.db.begin().await?;
            let mut settings = applications::ActiveModel {
                id: Set(application_id.into()),
                ..Default::default()
            };
            if let Some(value) = d.get("webhook") {
                let url = value.as_str().filter(|v| !v.is_empty());
                if let Some(url) = url {
                    ensure!(
                        url::Url::parse(url)?.scheme() == "https",
                        ErrorCode::InvalidWebhook
                    );
                }
                settings.webhook = Set(url.map(str::to_owned));
            }
            if let Some(value) = d.get("ip_allowlist") {
                settings.ip_allowlist = Set(client_ip::normalize_allowlist(value)?);
            }
            if let Some(value) = d.get("enabled") {
                settings.enabled = Set(value.as_bool().context(ErrorCode::InvalidInput)?);
            }
            if d.get("deposit_currency").is_some() {
                let currency = code(field(d, "deposit_currency")?)?;
                let precision = d["deposit_precision"]
                    .as_i64()
                    .context(ErrorCode::InvalidAmount)?;
                ensure!((0..=48).contains(&precision), ErrorCode::InvalidAmount);
                let convert = d["deposit_convert"]
                    .as_bool()
                    .context(ErrorCode::InvalidInput)?;
                if !convert {
                    crate::payments::orders::require_token(
                        &tx,
                        Some(&app.networks),
                        &currency,
                        None,
                    )
                    .await?;
                }
                settings.deposit_currency = Set(currency);
                settings.deposit_precision = Set(precision as i32);
                settings.deposit_convert = Set(convert);
            }
            settings.update(&tx).await?;
        }
        "cancel" => {
            let payload: IdPayload = parse(d, ErrorCode::InvalidInput)?;
            tx = app.db.begin().await?;
            crate::payments::orders::close(&tx, application_id, &payload.id).await?;
        }
        "mode" => {
            let payload: ModePayload = parse(d, ErrorCode::InvalidMode)?;
            ensure!((10..=86400).contains(&payload.ttl), ErrorCode::InvalidMode);
            tx = app.db.begin().await?;
            config::ActiveModel {
                id: Set(true),
                mode: Set(payload.mode.as_str().to_owned()),
                ttl: Set(payload.ttl as i32),
                ..Default::default()
            }
            .update(&tx)
            .await?;
        }
        "rate" | "remove-rate" => {
            let payload: RatePayload = parse(d, ErrorCode::InvalidInput)?;
            tx = app.db.begin().await?;
            let mode = config::Entity::find_by_id(true)
                .lock_shared()
                .one(&tx)
                .await?
                .context(ErrorCode::NoConfig)?
                .mode;
            ensure!(
                payload.mode.as_deref().is_none_or(|v| v == mode),
                ErrorCode::Conflict
            );
            let fiat = code(payload.fiat.trim())?;
            let coin = code(payload.coin.trim())?;
            if action == "rate" {
                ensure!(fiat != coin, ErrorCode::InvalidCurrency);
                let rate_str = payload.rate.as_deref().context(ErrorCode::InvalidInput)?;
                let model = fixed::ActiveModel {
                    mode: Set(mode),
                    fiat: Set(fiat),
                    coin: Set(coin),
                    rate: Set(decimal(rate_str.trim(), false)?.parse()?),
                };
                fixed::Entity::insert(model)
                    .on_conflict(
                        OnConflict::columns([
                            fixed::Column::Mode,
                            fixed::Column::Fiat,
                            fixed::Column::Coin,
                        ])
                        .update_column(fixed::Column::Rate)
                        .to_owned(),
                    )
                    .exec(&tx)
                    .await?;
            } else {
                fixed::Entity::delete_by_id((mode, fiat, coin))
                    .exec(&tx)
                    .await?;
            }
        }
        "asset-minimum" => {
            let payload: AssetMinimumPayload = parse(d, ErrorCode::InvalidInput)?;
            tx = app.db.begin().await?;
            tx.execute_unprepared("LOCK TABLE assets IN SHARE ROW EXCLUSIVE MODE")
                .await?;
            let asset = assets::Entity::find_by_id(payload.id)
                .one(&tx)
                .await?
                .context(ErrorCode::NotFound)?;
            let minimum = asset_minimum(payload.amount.trim(), asset.decimals)?;
            crate::ledger::minimums::change_asset(&tx, &asset, minimum).await?;
        }
        "asset" | "remove-asset" => {
            let payload: AssetTogglePayload = parse(d, ErrorCode::InvalidInput)?;
            let remove = action == "remove-asset";
            ensure!(
                !remove || !crate::payments::receivers::is_preset(&payload.id),
                ErrorCode::Conflict
            );
            let enabled = !remove && payload.enabled;
            if enabled {
                let asset = assets::Entity::find_by_id(&payload.id)
                    .one(&app.db)
                    .await?
                    .context(ErrorCode::NotFound)?;
                chain::require_allowed_asset(app, asset.chain, asset.contract.0).await?;
            }
            tx = app.db.begin().await?;
            assets::ActiveModel {
                id: Set(payload.id),
                enabled: Set(enabled),
                archived: Set(remove),
                ..Default::default()
            }
            .update(&tx)
            .await?;
        }
        "add-asset" => {
            let chain_check: ChainPayload = parse(d, ErrorCode::InvalidChain)?;
            ensure!(
                app.networks.contains(chain_check.chain),
                ErrorCode::NetworkUnavailable
            );
            let payload: AddAssetPayload = parse(d, ErrorCode::InvalidInput)?;
            let contract = payload
                .contract
                .trim()
                .parse::<alloy::primitives::Address>()
                .context(ErrorCode::InvalidAddress)?;
            let symbol = code(payload.symbol.trim())?;
            let decimals = chain::token_decimals(app, payload.chain, contract, &symbol).await?;
            let minimum = payload
                .min_deposit
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty());
            let minimum = asset_minimum(minimum.unwrap_or("0"), decimals)?;
            tx = app.db.begin().await?;
            let record = assets::ActiveModel {
                min_deposit: Set(minimum),
                id: Set(id("ast")),
                chain: Set(payload.chain),
                symbol: Set(symbol),
                contract: Set(Address(contract)),
                decimals: Set(decimals),
                enabled: Set(false),
                archived: Set(false),
            };
            let restored = assets::Entity::insert(record)
                .on_conflict(
                    OnConflict::columns([assets::Column::Chain, assets::Column::Contract])
                        .update_column(assets::Column::Archived)
                        .action_and_where(assets::Column::Archived.eq(true))
                        .to_owned(),
                )
                .exec_without_returning(&tx)
                .await?;
            ensure!(restored == 1, ErrorCode::Conflict);
        }
        "retry-webhook" => {
            let payload: IdPayload = parse(d, ErrorCode::InvalidInput)?;
            tx = app.db.begin().await?;
            crate::webhooks::redeliver(&tx, application_id, &payload.id).await?;
        }
        _ => bail!(ErrorCode::NotFound),
    }

    match action {
        "settings" => {
            events::append(
                &tx,
                Some(application_id),
                application_id,
                Event::SettingsChanged,
                None,
            )
            .await?;
        }
        "mode" | "rate" | "remove-rate" => {
            events::append(&tx, None, "rates", Event::RateUpdated, None).await?;
        }
        _ => {}
    }
    audit::Entity::insert(audit::ActiveModel {
        actor: Set(name.into()),
        action: Set(action.into()),
        detail: Set(d.clone()),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    tx.commit().await?;
    Ok(result)
}
