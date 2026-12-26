use crate::{
    App,
    chain::rpc,
    field,
    networks::{CATALOG, Network},
    storage::entity::{rpc_networks as networks, sweep_transactions as tx, usd_rates},
};
use alloy::primitives::U256;
use anyhow::{Context, Result};
use bigdecimal::{BigDecimal, ToPrimitive};
use chrono::Utc;
use futures_util::{StreamExt, stream};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, sea_query::Expr};
use serde_json::{Value, json};
use std::time::Duration;

fn quantity(result: Result<Value>) -> Option<BigDecimal> {
    let value = result.ok()?.as_str()?.parse::<U256>().ok()?;
    value.to_string().parse().ok()
}

// A partial sample can still show the latest balance or the cost per sweep.
// Only a complete sample can establish that the executor has enough gas.
fn status(
    balance: Option<&BigDecimal>,
    reserved: &BigDecimal,
    fee: Option<&BigDecimal>,
    config: &networks::Model,
) -> (&'static str, Option<i64>) {
    let Some(balance) = balance else {
        return ("unknown", None);
    };
    let funds = (balance - reserved).max(BigDecimal::default());
    let runs = fee
        .filter(|v| *v > &BigDecimal::default())
        .and_then(|v| (&funds / v).to_i64());
    let state = if funds == 0 || runs == Some(0) {
        "empty"
    } else if runs.is_some_and(|n| n < 5) {
        "critical"
    } else if balance < &config.min_balance
        || runs.is_some_and(|n| n < i64::from(config.warning_runs))
    {
        "low"
    } else if runs.is_none() {
        "unknown"
    } else {
        "healthy"
    };
    (state, runs)
}

async fn sample(app: &App, net: &Network, config: &networks::Model) -> Result<Value> {
    let id = net.chain_id;
    let address = field(&app.networks.get(id)?.deployment, "executor")?;
    let (balance, price) = tokio::join!(
        rpc(app, id, "eth_getBalance", json!([address, "latest"])),
        rpc(app, id, "eth_gasPrice", json!([])),
    );
    let scale = BigDecimal::new(1.into(), 18);
    let balance = quantity(balance).map(|value| value * &scale);
    let price = quantity(price).filter(|value| value > &BigDecimal::default());
    let active = tx::Entity::find().filter(tx::Column::Chain.eq(id));
    let reserved = active
        .clone()
        .filter(tx::Column::State.is_in(["broadcast", "broadcasting", "unknown"]))
        .select_only()
        .column_as(tx::Column::Budget.sum(), "reserved")
        .into_tuple::<Option<BigDecimal>>()
        .one(&app.db)
        .await?
        .flatten()
        .unwrap_or_default()
        * &scale;
    let recent = active
        .filter(tx::Column::State.eq("confirmed"))
        .filter(tx::Column::GasUsed.is_not_null())
        .order_by_desc(tx::Column::CreatedAt)
        .limit(50)
        .select_only()
        .columns([
            tx::Column::Items,
            tx::Column::GasUsed,
            tx::Column::CreatedAt,
        ])
        .into_tuple::<(i32, BigDecimal, chrono::DateTime<chrono::FixedOffset>)>()
        .all(&app.db)
        .await?;
    let average = |batch: bool| {
        let mut count = 0;
        let mut sum = BigDecimal::default();
        for (items, gas, _) in &recent {
            if (*items > 1) == batch {
                count += 1;
                sum += gas;
            }
        }
        (count > 0).then(|| sum / BigDecimal::from(count))
    };
    let single = average(false);
    let measured = single.is_some();
    let fee = price
        .as_ref()
        .map(|p| single.unwrap_or_else(|| 150000.into()) * p * &scale);
    let batch_fee = price
        .as_ref()
        .zip(average(true))
        .map(|(p, units)| units * p * &scale);
    let (state, runs) = status(balance.as_ref(), &reserved, fee.as_ref(), config);
    let usd = usd_rates::Entity::find_by_id(&net.native)
        .one(&app.db)
        .await?
        .filter(|u| u.rate > 0)
        .zip(balance.as_ref())
        .map(|(u, amount)| (amount / u.rate).to_plain_string());
    let decimal = |v: BigDecimal| v.normalized().to_plain_string();
    Ok(json!({
        "balance": balance.map(decimal),
        "usd": usd,
        "reserved": decimal(reserved),
        "gwei": price.map(|p| decimal(p * BigDecimal::new(1.into(), 9))),
        "fee": fee.map(decimal),
        "batch_fee": batch_fee.map(decimal),
        "measured": measured,
        "last_sweep": recent.first().map(|r|r.2),
        "runs": runs,
        "address": address,
        "symbol": net.native,
        "state": state
    }))
}

async fn update(app: &App, net: &Network, force: bool) -> Result<()> {
    use networks::Column as N;
    let id = net.chain_id;
    let previous = networks::Entity::find_by_id(id)
        .one(&app.db)
        .await?
        .context("INVALID_CHAIN")?;
    if previous.disabled {
        return Ok(());
    }
    if !force
        && previous
            .gas_checked
            .is_some_and(|t| t > Utc::now() - chrono::Duration::seconds(30))
    {
        return Ok(());
    }
    let sample = sample(app, net, &previous).await?;
    let state = field(&sample, "state")?;
    let unchanged = match previous.gas_checked {
        Some(t) => N::GasChecked.eq(t),
        None => N::GasChecked.is_null(),
    };
    let changed = networks::Entity::update_many()
        .filter(N::Chain.eq(id))
        .filter(N::Disabled.eq(false))
        .filter(unchanged)
        .col_expr(N::GasSnapshot, Expr::val(sample.clone()))
        .col_expr(N::GasChecked, Expr::val(Utc::now().fixed_offset()))
        .col_expr(N::GasState, Expr::val(state))
        .exec(&app.db)
        .await?;
    if changed.rows_affected > 0
        && previous.gas_state.as_deref() != Some(state)
        && state != "unknown"
        && (state != "healthy"
            || matches!(
                previous.gas_state.as_deref(),
                Some("empty" | "critical" | "low")
            ))
    {
        tracing::info!(chain = id, state, "Sweep gas balance changed");
        if let (Ok(token), Ok(chat)) = (
            std::env::var("RILLPAY_TELEGRAM_BOT_TOKEN"),
            std::env::var("RILLPAY_TELEGRAM_CHAT_ID"),
        ) {
            let message = format!(
                "RillPay{}: {} gas is {} ({} {})",
                if app.networks.live { "" } else { " on Anvil" },
                net.name,
                state,
                field(&sample, "balance")?,
                net.native
            );
            let sent = app
                .http
                .post(format!("https://api.telegram.org/bot{token}/sendMessage"))
                .json(&json!({"chat_id":chat,"text":message}))
                .send()
                .await;
            if !sent.is_ok_and(|r| r.status().is_success()) {
                tracing::warn!(chain = id, "Gas alert delivery failed");
            }
        }
    }
    Ok(())
}
async fn refresh(app: &App, force: bool) {
    let active = CATALOG
        .iter()
        .filter(|net| app.networks.running(net.chain_id));
    stream::iter(active)
        .for_each_concurrent(6, |net| async move {
            if let Err(e) = update(app, net, force).await {
                tracing::warn!(chain=net.chain_id,%e,"Balance refresh failed");
            }
        })
        .await;
}

pub async fn balances(app: &App, d: &Value) -> Result<Value> {
    if d["refresh"] == true {
        refresh(app, true).await;
    }
    let rows = networks::Entity::find()
        .order_by_asc(networks::Column::Chain)
        .all(&app.db)
        .await?;
    Ok(Value::Array(
        rows.into_iter()
            .filter(|n| app.networks.running(n.chain))
            .map(|n| {
                let fresh = n
                    .gas_checked
                    .is_some_and(|t| t > Utc::now() - chrono::Duration::seconds(90));
                json!({"chain":n.chain,"gas_checked":n.gas_checked,"warning_runs":n.warning_runs,
            "min_balance":n.min_balance.to_plain_string(),"wallet":n.gas_snapshot.filter(|_|fresh)})
            })
            .collect(),
    ))
}
pub async fn worker(app: App, mut stop: tokio::sync::watch::Receiver<bool>) {
    while !*stop.borrow() {
        refresh(&app, false).await;
        if crate::shared::sleep_or_stop(Duration::from_secs(5), &mut stop).await {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_wallet_samples_do_not_invent_sweep_capacity() {
        let config = networks::Model {
            accepting: true,
            disabled: false,
            start_at_head: false,
            display_name: None,
            poll_interval_ms: None,
            chain: 56,
            monitoring: false,
            discovered_at: None,
            warning_runs: 20,
            min_balance: 1.into(),
            gas_snapshot: None,
            gas_checked: None,
            gas_state: None,
        };
        let balance = quantity(Ok(json!("0x64"))).unwrap();
        let missing = quantity(Err(anyhow::anyhow!("RPC_DISAGREEMENT")));
        let reserved = BigDecimal::from(0);
        let fee = BigDecimal::from(2);
        assert_eq!(
            status(Some(&balance), &reserved, missing.as_ref(), &config),
            ("unknown", None)
        );
        assert_eq!(
            status(None, &reserved, Some(&fee), &config),
            ("unknown", None)
        );
        assert_eq!(
            status(Some(&balance), &reserved, Some(&fee), &config),
            ("healthy", Some(50))
        );
        assert_eq!(
            status(Some(&balance), &balance, None, &config),
            ("empty", None)
        );
    }
}
