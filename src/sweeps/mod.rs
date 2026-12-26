pub(crate) mod candidates;
pub mod reconciliation;
pub mod wallets;
use crate::{App, chain, jobs, rates, storage};
use alloy::{
    primitives::{U256, hex},
    sol,
    sol_types::SolCall,
};
use anyhow::{Context, Result};
use bigdecimal::BigDecimal;
use candidates::{Candidate, Item};
use serde_json::{Value, json};
use std::time::Duration;

sol! {
 struct Request { bytes32 salt; address asset; }
 function sweep(bytes32 salt, address asset);
 function sweepAsset(address asset, bytes32[] salts);
 function batchSweep(Request[] items);
}

fn transaction(network: &Value, rows: &[Item]) -> Result<Value> {
    let items: Vec<_> = rows
        .iter()
        .map(|row| Request {
            salt: row.salt.0,
            asset: row.contract.0,
        })
        .collect();
    let first = items.first().context("NO_BALANCE")?;
    let asset = first.asset;
    let (target, input) = if items.len() == 1 {
        (
            "deployer",
            sweepCall {
                salt: first.salt,
                asset,
            }
            .abi_encode(),
        )
    } else if items.iter().all(|item| item.asset == asset) {
        let salts = items.into_iter().map(|item| item.salt).collect();
        ("deployer", sweepAssetCall { asset, salts }.abi_encode())
    } else {
        ("factory", batchSweepCall { items }.abi_encode())
    };
    Ok(json!({
        "from": network["executor"],
        "to": network[target],
        "data": hex::encode_prefixed(input)
    }))
}

const MAX_BATCH_SIZE: usize = 64;
const MAX_BATCH_GAS: u64 = 5_000_000;

fn gas_limit(estimate: U256, live: bool) -> U256 {
    // Another payment can reach a receiver between estimation and submission.
    if live {
        estimate.saturating_add(estimate / U256::from(5))
    } else {
        estimate
    }
}

// Candidates are ordered by asset. Keep the minimum transaction count, prefer
// a token boundary, and otherwise balance the remaining work across batches.
fn batch_len(rows: &[Candidate]) -> usize {
    let batches = rows.len().div_ceil(MAX_BATCH_SIZE);
    if batches <= 1 {
        return rows.len();
    }
    let target = rows.len().div_ceil(batches);
    let minimum = rows.len() - (batches - 1) * MAX_BATCH_SIZE;
    (minimum..=MAX_BATCH_SIZE)
        .filter(|&i| rows[i - 1].item.contract != rows[i].item.contract)
        .min_by_key(|i| i.abs_diff(target))
        .unwrap_or(target)
}

fn plan_batches(rows: &mut [Candidate]) -> Vec<Vec<&Candidate>> {
    rows.sort_by(|a, b| {
        a.item
            .contract
            .cmp(&b.item.contract)
            .then_with(|| b.usd.cmp(&a.usd))
    });
    // Reserve contiguous slots for each asset, then deal its largest balances
    // across the batches that hold it before filling their second slots.
    let mut slots = Vec::with_capacity(rows.len());
    let mut batches = Vec::new();
    let mut remaining = &rows[..];
    while !remaining.is_empty() {
        let (chunk, rest) = remaining.split_at(batch_len(remaining));
        for asset in chunk.chunk_by(|a, b| a.item.contract == b.item.contract) {
            for index in 0..asset.len() {
                slots.push((asset[0].item.contract, index, batches.len()));
            }
        }
        batches.push(Vec::with_capacity(chunk.len()));
        remaining = rest;
    }
    slots.sort_unstable();
    for (row, (_, _, batch)) in rows.iter().zip(slots) {
        batches[batch].push(row);
    }
    batches
}

// Use the last estimate's average cost to choose a smaller trial batch.
// Only a fresh estimate for the exact transaction can authorize submission.
fn trim_for_fee(group: &mut Vec<&Candidate>, native_fee: &BigDecimal, fee_bps: i32) {
    // A partial total understates the batch value. Only compare fully priced transactions.
    let Some(rate) = &group[0].gas_rate else {
        return;
    };
    let Some(usd) = group
        .iter()
        .map(|entry| entry.usd.as_ref())
        .sum::<Option<BigDecimal>>()
    else {
        return;
    };
    let scaled_cost = native_fee / rate * 10_000;
    if scaled_cost <= usd * fee_bps {
        return;
    }

    let count = group.len();
    group.sort_by(|a, b| b.usd.cmp(&a.usd));
    let mut total = BigDecimal::from(0);
    let mut keep = 0;
    for (index, entry) in group.iter().take(count - 1).enumerate() {
        let Some(usd) = &entry.usd else { break };
        total += usd;
        if &total * fee_bps * count as u32 >= &scaled_cost * (index + 1) as u32 {
            keep = index + 1;
        }
    }
    group.truncate(keep);
    group.sort_by_key(|entry| entry.item.contract);
}

async fn submit(
    app: &App,
    items: &[Item],
    tx: Value,
    fees: &reconciliation::Fees,
    automatic: bool,
) -> Result<Value> {
    let result = reconciliation::submit(app, items[0].chain, tx, fees, items, automatic).await?;
    if result["deferred"] != true {
        metrics::counter!("rillpay_sweeps_total").increment(items.len() as u64);
    }
    Ok(result)
}

pub async fn manual(app: &App, m: &str, id: &str) -> Result<Value> {
    let item = candidates::find(&app.db, m, id)
        .await?
        .context("NO_BALANCE")?;
    let chain = item.chain;
    chain::check_destinations(app, chain).await?;
    let fees = reconciliation::Fees::load(app, chain).await?;
    let items = [item];
    let tx = transaction(&app.networks.get(chain)?.deployment, &items)?;
    submit(app, &items, tx, &fees, false).await
}

async fn sweep_chain(
    app: &App,
    mut batch: Vec<Candidate>,
    config: &storage::entity::config::Model,
) -> Result<()> {
    let chain = batch[0].item.chain;
    let network = &app.networks.get(chain)?.deployment;
    let fees = reconciliation::Fees::load(app, chain).await?;
    let price: BigDecimal = fees.price.to_string().parse()?;
    chain::check_destinations(app, chain).await?;
    let assets = batch.iter().map(|entry| entry.item.contract.0).collect();
    let flags = chain::registry_availability(app, chain, assets).await?;
    let disabled: Vec<_> = batch
        .iter()
        .zip(&flags)
        .filter(|(_, enabled)| !**enabled)
        .map(|(entry, _)| entry.item.id.as_str())
        .collect();
    if !disabled.is_empty() {
        candidates::defer(&app.db, &disabled).await?;
        let mut enabled = flags.into_iter();
        batch.retain(|_| enabled.next() == Some(true));
    }
    for chunk in plan_batches(&mut batch) {
        let mut pending = vec![chunk];
        while let Some(mut group) = pending.pop() {
            let items: Vec<_> = group.iter().map(|entry| entry.item.clone()).collect();
            let mut tx = transaction(network, &items)?;
            // Split only before signing. A network outage must not trigger a retry tree.
            let estimate = match chain::rpc(app, chain, "eth_estimateGas", json!([tx])).await {
                Ok(gas) => Some(gas.as_str().context("RPC_ERROR")?.parse::<U256>()?),
                Err(error) if error.is::<chain::EstimateReverted>() => None,
                Err(error) => return Err(error),
            };
            let Some(units) = estimate
                .filter(|&units| gas_limit(units, app.networks.live) <= U256::from(MAX_BATCH_GAS))
            else {
                if group.len() > 1 {
                    let right = group.split_off(group.len() / 2);
                    pending.push(right);
                    pending.push(group);
                } else {
                    let id = &group[0].item.id;
                    candidates::defer(&app.db, &[id]).await?;
                    tracing::warn!(chain, quote = %id, ?estimate, "Sweep reverted or exceeded gas limit");
                }
                continue;
            };
            tx["gas"] = json!(units);
            let native_fee =
                &price * units.to_string().parse::<BigDecimal>()? / BigDecimal::from(10u64.pow(18));
            trim_for_fee(&mut group, &native_fee, config.fee_bps);
            if group.len() != items.len() {
                if !group.is_empty() {
                    pending.push(group);
                }
                continue;
            }
            if let Err(error) = submit(app, &items, tx, &fees, true).await {
                tracing::warn!(chain, %error, "Sweep submission deferred");
            }
        }
    }
    Ok(())
}

pub async fn automatic(app: &App, wait_secs: u32) -> Result<()> {
    use sea_orm::EntityTrait;
    use storage::entity::config;
    let config = config::Entity::find_by_id(true)
        .one(&app.db)
        .await?
        .context("NO_CONFIG")?;
    if !config.auto_sweep {
        return Ok(());
    }
    if config.mode == "auto"
        && let Err(error) = rates::refresh(app, "USD", config.ttl).await
    {
        tracing::warn!(%error, "USD feed refresh failed");
    }
    let mut batches = std::collections::BTreeMap::<_, Vec<Candidate>>::new();
    for entry in candidates::due(&app.db, wait_secs, &config.threshold).await? {
        batches.entry(entry.item.chain).or_default().push(entry);
    }
    for (chain, batch) in batches {
        if let Err(error) = sweep_chain(app, batch, &config).await {
            tracing::warn!(chain, %error, "Sweep deferred");
        }
    }
    Ok(())
}
async fn enqueue_all(app: &App) -> Result<()> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, SelectExt};
    use storage::entity::config;
    if config::Entity::find_by_id(true)
        .filter(config::Column::AutoSweep.eq(true))
        .exists(&app.db)
        .await?
    {
        jobs::enqueue(&app.db, "sweeps", None, "*").await?;
    }
    Ok(())
}
// Fees and quiet windows also change without a new transfer. Multiple schedulers
// coalesce into one outstanding evaluation, using the same worker as event-driven jobs.
pub async fn schedule(app: App, mut stop: tokio::sync::watch::Receiver<bool>) {
    while !*stop.borrow() {
        if let Err(err) = enqueue_all(&app).await {
            tracing::warn!(%err, "Sweep scheduling delayed");
        }
        if crate::shared::sleep_or_stop(Duration::from_secs(30), &mut stop).await {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::primitives::{Address, B256};
    use storage::bytes::Bytes32;

    fn candidate(i: usize, asset: u8, usd: i32) -> Candidate {
        Candidate {
            item: Item {
                id: i.to_string(),
                chain: 1,
                salt: Bytes32(B256::ZERO),
                contract: storage::bytes::Address(Address::repeat_byte(asset)),
            },
            usd: Some(usd.into()),
            gas_rate: Some(1.into()),
        }
    }

    #[test]
    fn live_gas_limit_includes_headroom_before_splitting() {
        let cap = U256::from(MAX_BATCH_GAS);
        assert_eq!(gas_limit(cap, false), cap);
        assert_eq!(
            gas_limit(U256::from(1_000_000), true),
            U256::from(1_200_000)
        );
        assert!(gas_limit(U256::from(4_166_667), true) <= cap);
        assert!(gas_limit(U256::from(4_166_668), true) > cap);
    }

    #[test]
    fn prefer_whole_assets_without_adding_transactions() {
        let mut rows: Vec<_> = (0..=256)
            .map(|i| candidate(i, u8::from(i >= 8), 1))
            .collect();
        assert_eq!(batch_len(&rows[..16]), 16);
        assert_eq!(batch_len(&rows[..64]), 64);
        assert_eq!(batch_len(&rows[8..73]), 33);
        assert_eq!(batch_len(&rows[..72]), 8);
        for size in 1..=rows.len() {
            let batches = plan_batches(&mut rows[..size]);
            assert_eq!(batches.len(), size.div_ceil(64));
            assert!(batches.iter().all(|group| (1..=64).contains(&group.len())));
            let ids: std::collections::HashSet<_> =
                batches.iter().flatten().map(|row| &row.item.id).collect();
            assert_eq!(ids.len(), size);
        }
    }

    #[test]
    fn share_larger_balances_across_batches_of_the_same_asset() {
        let mut rows: Vec<_> = (0..128)
            .map(|i| candidate(i, 1, if i < 4 { 100 } else { 2 }))
            .collect();
        let batches = plan_batches(&mut rows);
        assert_eq!(batches.len(), 2);
        for group in batches {
            assert_eq!(
                group
                    .iter()
                    .filter_map(|row| row.usd.as_ref())
                    .sum::<BigDecimal>(),
                324
            );
        }
    }

    #[test]
    fn percentage_cap_requires_both_rates_and_allows_the_boundary() {
        let mut row = candidate(1, 1, 100);
        row.gas_rate = Some(2.into());
        let mut group = vec![&row];
        trim_for_fee(&mut group, &2.into(), 100);
        assert_eq!(group.len(), 1);
        trim_for_fee(&mut group, &3.into(), 100);
        assert!(group.is_empty());

        let mut unpriced = candidate(2, 2, 1);
        unpriced.usd = None;
        let mut mixed = vec![&row, &unpriced];
        trim_for_fee(&mut mixed, &3.into(), 100);
        assert_eq!(mixed.len(), 2);

        row.gas_rate = None;
        let mut missing_gas = vec![&row];
        trim_for_fee(&mut missing_gas, &3.into(), 100);
        assert_eq!(missing_gas.len(), 1);
    }

    #[test]
    fn over_budget_batch_retries_a_strictly_smaller_subset() {
        let rows = [
            candidate(0, 1, 1),
            candidate(1, 2, 100),
            candidate(2, 1, 10),
        ];
        let mut group: Vec<_> = rows.iter().collect();
        // $1.20 over three balances projects $0.80 for two and $0.40 for one.
        trim_for_fee(&mut group, &BigDecimal::new(120.into(), 2), 50);
        assert_eq!(group.len(), 1);
        assert_eq!(group[0].usd, Some(100.into()));
        trim_for_fee(&mut group, &1.into(), 50);
        assert!(group.is_empty());
    }

    #[test]
    fn route_sweeps_by_deployment_and_asset() -> Result<()> {
        let network = json!({"executor":"sender","deployer":"direct","factory":"proxy"});
        let salts = [B256::repeat_byte(2), B256::repeat_byte(3)];
        let mut rows = salts.map(|salt| Item {
            id: String::new(),
            chain: 1,
            salt: Bytes32(salt),
            contract: storage::bytes::Address(Address::ZERO),
        });
        let data = |tx: &Value| hex::decode(tx["data"].as_str().unwrap());

        let single = transaction(&network, &rows[..1])?;
        assert_eq!(single["to"], "direct");
        assert_eq!(sweepCall::abi_decode(&data(&single)?)?.salt, salts[0]);

        let compact = transaction(&network, &rows)?;
        assert_eq!(compact["to"], "direct");
        let call = sweepAssetCall::abi_decode(&data(&compact)?)?;
        assert_eq!((call.asset, call.salts), (Address::ZERO, salts.to_vec()));

        rows[1].contract = storage::bytes::Address(Address::repeat_byte(4));
        let mixed = transaction(&network, &rows)?;
        assert_eq!(mixed["to"], "proxy");
        let items = batchSweepCall::abi_decode(&data(&mixed)?)?.items;
        assert_eq!(items[1].asset, Address::repeat_byte(4));
        Ok(())
    }
}
