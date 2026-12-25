use super::overview::overview;
use crate::events::{self, Event};
use crate::payments::orders::create;
use crate::{App, chain, client_ip, field, id, key, rates, storage, sweeps};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use casbin::CoreApi;
use rates::{code, decimal};
use redis::AsyncCommands;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
    sea_query::OnConflict,
};
use sea_orm::{ConnectionTrait, TransactionTrait};
use serde_json::{Value, json};
use storage::bytes::Address;
use storage::entity::{applications, assets, audit, config, orders, rates as fixed};

fn asset_minimum(input: &str, decimals: i32) -> Result<bigdecimal::BigDecimal> {
    let value = decimal(input, true)?
        .parse::<bigdecimal::BigDecimal>()?
        .normalized();
    ensure!(
        value.fractional_digit_count() <= i64::from(decimals),
        "INVALID_AMOUNT"
    );
    Ok(value)
}

pub async fn admin(app: &App, user: &Value, action: &str, d: &Value) -> Result<Value> {
    let application_id = d["application_id"]
        .as_str()
        .or(user["application_id"].as_str())
        .unwrap_or(crate::shared::DEFAULT_APPLICATION);
    ensure!(
        crate::shared::is_application_id(application_id),
        "NOT_FOUND"
    );
    let name = field(user, "name")?;
    ensure!(
        app.policy.enforce((
            field(user, "role")?,
            user["application_id"].as_str().unwrap_or(""),
            application_id,
            action
        ))?,
        "FORBIDDEN"
    );
    if let Some(value) = d["id"].as_str() {
        let valid = match action {
            "deposit-address" | "cancel" | "review-preview" | "review-payment" => {
                crate::shared::is_order_id(value)
            }
            "sweep" | "simulate" => crate::shared::valid_id(value, &["qte"]),
            "retry-webhook" => crate::shared::valid_id(value, &["evt"]),
            "asset" | "remove-asset" | "asset-minimum" => {
                crate::payments::receivers::is_asset_id(value)
            }
            _ => true,
        };
        ensure!(valid, "NOT_FOUND");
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
                .context("NOT_FOUND")?;
            ensure!(application.enabled, "APPLICATION_DISABLED");
            let preview = action == "review-preview";
            let result =
                crate::ledger::review::resolve(&tx, application_id, name, d, preview).await?;
            if preview {
                tx.rollback().await?;
            } else {
                audit::Entity::insert(audit::ActiveModel {
                    actor:Set(name.into()), action:Set(action.into()),
                    detail:Set(json!({"application_id":application_id, "id":d["id"], "chain":d["chain"],
                        "tx":d["tx"], "idx":d["idx"], "decision":d["decision"], "resolution":result})),
                    ..Default::default()
                }).exec_without_returning(&tx).await?;
                tx.commit().await?;
            }
            return Ok(result);
        }
        "dashboard" => return super::dashboard::summary(app, application_id, d).await,
        "deposit-address" => {
            let order = orders::Entity::find_by_id(field(d, "id")?)
                .filter(orders::Column::ApplicationId.eq(application_id))
                .filter(orders::Column::Kind.eq("deposit"))
                .one(&app.db)
                .await?
                .context("NOT_FOUND")?;
            return crate::hosted::details(app, order, d, None).await;
        }
        "addresses" => return super::addresses::list(app, application_id, d).await,
        "destinations" => {
            let chain = i32::try_from(d["chain"].as_i64().context("INVALID_CHAIN")?)
                .context("INVALID_CHAIN")?;
            ensure!(app.networks.contains(chain), "INVALID_CHAIN");
            return chain::destinations(app, chain).await;
        }
        "gas-wallets" => return sweeps::wallets::balances(app, d).await,
        op if op.starts_with("rpc-") => {
            return crate::blockchain::pool::admin(app, name, op, d).await;
        }
        "overview" => return overview(app, user, application_id, d).await,
        "create" => {
            let tx = app.db.begin().await?;
            let order = create(&tx, &app.origin, application_id, d).await?;
            tx.commit().await?;
            return Ok(order);
        }
        "webhooks" => return crate::webhooks::history(&app.db, application_id, d).await,
        "simulate" => return chain::simulate(app, application_id, d).await,
        "sweep" => return sweeps::manual(app, application_id, field(d, "id")?).await,
        "invite" => {
            let role = field(d, "role")?;
            ensure!(matches!(role, "operator" | "viewer"), "INVALID_ROLE");
            let token = key();
            let _: () = app
                .auth
                .clone()
                .set_ex(format!("invite:{token}"), d.to_string(), 86400)
                .await?;
            return Ok(json!({"url":format!("{}/?invite={token}",app.origin)}));
        }
        _ => {}
    }
    let tx;
    let mut result = json!({});
    match action {
        "applications" => {
            let application_id = id("app");
            tx = app.db.begin().await?;
            applications::Entity::insert(applications::ActiveModel {
                id: Set(application_id.clone()),
                name: Set(field(d, "name")?.into()),
                ..Default::default()
            })
            .exec(&tx)
            .await?;
            result = json!({"id":application_id});
        }
        "keys" => {
            // Without `replace`, both secrets are new. Each has its own users, so
            // replacing one must not break the other.
            let (api, hook) = match d.get("replace").map(Value::as_str) {
                None => (true, true),
                Some(Some("api")) => (true, false),
                Some(Some("webhook")) => (false, true),
                _ => bail!("INVALID_INPUT"),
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
            let fee = d["fee_bps"].as_i64().context("INVALID_AMOUNT")?;
            ensure!((1..=10000).contains(&fee), "INVALID_AMOUNT");
            tx = app.db.begin().await?;
            config::ActiveModel {
                id: Set(true),
                auto_sweep: Set(d["auto_sweep"].as_bool().context("INVALID_INPUT")?),
                threshold: Set(decimal(field(d, "threshold")?, false)?.parse()?),
                fee_bps: Set(fee as i32),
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
                    ensure!(url::Url::parse(url)?.scheme() == "https", "INVALID_WEBHOOK");
                }
                settings.webhook = Set(url.map(str::to_owned));
            }
            if let Some(value) = d.get("ip_allowlist") {
                settings.ip_allowlist = Set(client_ip::normalize_allowlist(value)?);
            }
            if let Some(value) = d.get("enabled") {
                settings.enabled = Set(value.as_bool().context("INVALID_INPUT")?);
            }
            if d.get("deposit_currency").is_some() {
                let currency = code(field(d, "deposit_currency")?)?;
                let precision = d["deposit_precision"].as_i64().context("INVALID_AMOUNT")?;
                ensure!((0..=48).contains(&precision), "INVALID_AMOUNT");
                let convert = d["deposit_convert"].as_bool().context("INVALID_INPUT")?;
                if !convert {
                    crate::payments::orders::require_token(&tx, &currency, None).await?;
                }
                settings.deposit_currency = Set(currency);
                settings.deposit_precision = Set(precision as i32);
                settings.deposit_convert = Set(convert);
            }
            settings.update(&tx).await?;
        }
        "cancel" => {
            tx = app.db.begin().await?;
            crate::payments::orders::close(&tx, application_id, field(d, "id")?).await?;
        }
        "mode" => {
            tx = app.db.begin().await?;
            let mode = field(d, "mode")?;
            let ttl = d["ttl"].as_i64().unwrap_or(300);
            ensure!(
                matches!(mode, "auto" | "fixed") && (10..=86400).contains(&ttl),
                "INVALID_MODE"
            );
            config::ActiveModel {
                id: Set(true),
                mode: Set(mode.to_owned()),
                ttl: Set(ttl as i32),
                ..Default::default()
            }
            .update(&tx)
            .await?;
        }
        "rate" | "remove-rate" => {
            tx = app.db.begin().await?;
            let mode = config::Entity::find_by_id(true)
                .lock_shared()
                .one(&tx)
                .await?
                .context("NO_CONFIG")?
                .mode;
            ensure!(d.get("mode").is_none_or(|v| v == &mode), "CONFLICT");
            let fiat = code(field(d, "fiat")?)?;
            let coin = code(field(d, "coin")?)?;
            if action == "rate" {
                ensure!(fiat != coin, "INVALID_CURRENCY");
                let model = fixed::ActiveModel {
                    mode: Set(mode),
                    fiat: Set(fiat),
                    coin: Set(coin),
                    rate: Set(decimal(field(d, "rate")?, false)?.parse()?),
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
            tx = app.db.begin().await?;
            tx.execute_unprepared("LOCK TABLE assets IN SHARE ROW EXCLUSIVE MODE")
                .await?;
            let asset = assets::Entity::find_by_id(field(d, "id")?)
                .one(&tx)
                .await?
                .context("NOT_FOUND")?;
            let minimum = asset_minimum(field(d, "amount")?, asset.decimals)?;
            crate::ledger::minimums::change_asset(&tx, &asset, minimum).await?;
        }
        "asset" | "remove-asset" => {
            let id = field(d, "id")?;
            let remove = action == "remove-asset";
            ensure!(
                !remove || !crate::payments::receivers::is_preset(id),
                "CONFLICT"
            );
            let enabled = !remove && d["enabled"] == true;
            if enabled {
                let asset = assets::Entity::find_by_id(id)
                    .one(&app.db)
                    .await?
                    .context("NOT_FOUND")?;
                chain::require_allowed_asset(app, asset.chain, asset.contract.0).await?;
            }
            tx = app.db.begin().await?;
            assets::ActiveModel {
                id: Set(id.into()),
                enabled: Set(enabled),
                archived: Set(remove),
                ..Default::default()
            }
            .update(&tx)
            .await?;
        }
        "add-asset" => {
            let chain = i32::try_from(d["chain"].as_i64().context("INVALID_CHAIN")?)
                .context("INVALID_CHAIN")?;
            ensure!(app.networks.contains(chain), "NETWORK_UNAVAILABLE");
            let contract = field(d, "contract")?
                .parse::<alloy::primitives::Address>()
                .context("INVALID_ADDRESS")?;
            let symbol = code(field(d, "symbol")?)?;
            let decimals = chain::token_decimals(app, chain, contract, &symbol).await?;
            let minimum = d["min_deposit"].as_str().filter(|v| !v.is_empty());
            let minimum = asset_minimum(minimum.unwrap_or("0"), decimals)?;
            tx = app.db.begin().await?;
            let record = assets::ActiveModel {
                min_deposit: Set(minimum),
                id: Set(id("ast")),
                chain: Set(chain),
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
            ensure!(restored == 1, "CONFLICT");
        }
        "retry-webhook" => {
            tx = app.db.begin().await?;
            crate::webhooks::redeliver(&tx, application_id, field(d, "id")?).await?;
        }
        _ => bail!("NOT_FOUND"),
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
