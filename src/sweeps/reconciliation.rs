use super::candidates::{Item, sweepable};
use crate::storage::bytes::Bytes32;
use crate::storage::{
    entity::{config, cursor_state, quotes, rpc_networks, sweep_intents, sweep_transactions},
    from_now,
};
use crate::{App, blockchain::decoder::number, chain::rpc, field};
use alloy::{
    consensus::{SignableTransaction, TxEip1559, TxEnvelope},
    eips::eip2718::Encodable2718,
    network::TxSigner,
    primitives::{Address, Signature, TxKind, U256, hex, keccak256},
};
use anyhow::{Context, Result, bail, ensure};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
    QueryTrait, Select, SelectExt, Set, TransactionTrait,
    sea_query::{self, Expr, LockBehavior, LockType, OnConflict},
};
use serde_json::{Value, json};
use std::time::Duration;
use sweep_intents::Column as I;
use sweep_transactions::Column as T;
use uuid::Uuid;

/// States a transaction can still leave. "confirmed" and "failed" are final.
const OUTSTANDING: [&str; 3] = ["broadcasting", "unknown", "broadcast"];

/// Reservations of one batch that are still held.
fn held(batch: Uuid) -> Select<sweep_intents::Entity> {
    sweep_intents::Entity::find()
        .filter(I::Batch.eq(batch))
        .filter(I::ReleasedAt.is_null())
}

/// Current fees. The base fee can double before the transaction is stuck, and the
/// network refunds whatever it does not charge.
pub struct Fees {
    pub price: U256,
    pub(crate) max: U256,
    pub(crate) tip: U256,
}

impl Fees {
    pub async fn load(app: &App, chain: i32) -> Result<Self> {
        let (price, block) = tokio::try_join!(
            rpc(app, chain, "eth_gasPrice", json!([])),
            rpc(app, chain, "eth_getBlockByNumber", json!(["latest", false])),
        )?;
        let price: U256 = price.as_str().context("RPC_ERROR")?.parse()?;
        let base: U256 = field(&block, "baseFeePerGas")?.parse()?;
        Self::new(price, base).context("RPC_ERROR")
    }

    pub(crate) fn new(price: U256, base: U256) -> Option<Self> {
        let tip = price.saturating_sub(base);
        let max = base.checked_mul(U256::from(2))?.checked_add(tip)?;
        Some(Self { price, max, tip })
    }
}

pub(crate) async fn sign<S: TxSigner<Signature> + Sync + ?Sized>(
    key: &S,
    evm_id: i64,
    nonce: i64,
    request: &Value,
) -> Result<Vec<u8>> {
    let amount = |name| -> Result<u128> { Ok(field(request, name)?.parse::<U256>()?.try_into()?) };
    ensure!(
        field(request, "from")?.parse::<Address>()? == key.address(),
        "SIGNER_UNAVAILABLE"
    );
    let mut tx = TxEip1559 {
        chain_id: evm_id.try_into()?,
        nonce: nonce.try_into()?,
        gas_limit: amount("gas")?.try_into()?,
        max_fee_per_gas: amount("maxFeePerGas")?,
        max_priority_fee_per_gas: amount("maxPriorityFeePerGas")?,
        to: TxKind::Call(field(request, "to")?.parse()?),
        value: U256::ZERO,
        // Contract creation calldata can exceed the public API string limit.
        input: serde_json::from_value(request["data"].clone())?,
        ..TxEip1559::default()
    };
    let signature = key.sign_transaction(&mut tx).await?;
    Ok(TxEnvelope::from(tx.into_signed(signature)).encoded_2718())
}

// A lagging node can report a count that leaves out transactions sent moments ago.
async fn next_nonce(app: &App, chain: i32, sender: &str) -> Result<i64> {
    let params = json!([sender, "pending"]);
    let count = number(&rpc(app, chain, "eth_getTransactionCount", params).await?)?;
    let latest = sweep_transactions::Entity::find()
        .select_only()
        .column_as(T::Nonce.max(), "nonce")
        .filter(T::Chain.eq(chain))
        .filter(T::Sender.eq(sender.parse::<crate::storage::bytes::Address>()?))
        .filter(T::State.is_in(OUTSTANDING))
        .into_tuple::<Option<i64>>()
        .one(&app.db)
        .await?
        .flatten();
    Ok(latest.map_or(count, |nonce| count.max(nonce + 1)))
}

// Persist the exact replayable bytes before any network broadcast.
pub async fn submit(
    app: &App,
    chain: i32,
    mut request: Value,
    fees: &Fees,
    rows: &[Item],
    automatic: bool,
) -> Result<Value> {
    let live = app.networks.live;
    ensure!(!live || app.executor.is_some(), "SIGNER_UNAVAILABLE");
    let sender = field(&request, "from")?.to_owned();
    let evm_id = app.networks.get(chain)?.evm_id;
    let chain_id = rpc(app, chain, "eth_chainId", json!([])).await?;
    ensure!(number(&chain_id)? == evm_id, "NETWORK_UNAVAILABLE");
    if request["gas"].is_null() {
        request["gas"] = rpc(app, chain, "eth_estimateGas", json!([request])).await?;
    }
    request["chainId"] = chain_id;
    let gas = super::gas_limit(field(&request, "gas")?.parse()?, live);
    request["gas"] = json!(gas);
    request["maxFeePerGas"] = json!(fees.max);
    request["maxPriorityFeePerGas"] = json!(fees.tip);
    let budget = gas.checked_mul(fees.max).context("INVALID_AMOUNT")?;
    let funds = rpc(app, chain, "eth_getBalance", json!([sender, "pending"])).await?;
    if funds.as_str().context("RPC_ERROR")?.parse::<U256>()? < budget {
        if automatic {
            return Ok(json!({"deferred":true,"reason":"INSUFFICIENT_GAS"}));
        }
        bail!("INSUFFICIENT_GAS");
    }
    let nonce = next_nonce(app, chain, &sender).await?;
    let raw = if let Some(key) = &app.executor {
        sign(key.signer(), evm_id, nonce, &request).await?
    } else {
        request["nonce"] = json!(format!("0x{nonce:x}"));
        let signed = rpc(app, chain, "eth_signTransaction", json!([request])).await?;
        hex::decode(signed.as_str().context("RPC_ERROR")?)?
    };
    let hash = Bytes32(keccak256(&raw));
    let batch = Uuid::now_v7();
    let db = app.db.begin().await?;
    if automatic {
        let settings = config::Entity::find_by_id(true)
            .lock_shared()
            .one(&db)
            .await?
            .context("NO_CONFIG")?;
        ensure!(settings.auto_sweep, "CONFLICT");
    }
    let inserted = sweep_transactions::Entity::insert(sweep_transactions::ActiveModel {
        id: Set(batch),
        chain: Set(chain),
        sender: Set(sender.parse()?),
        nonce: Set(nonce),
        signed_tx: Set(raw.clone()),
        hash: Set(hash),
        state: Set("broadcasting".into()),
        budget: Set(Some(budget.to_string().parse()?)),
        items: Set(Some(rows.len() as i32)),
        ..Default::default()
    })
    .on_conflict(OnConflict::new().do_nothing().to_owned())
    .exec_without_returning(&db)
    .await?;
    ensure!(inserted == 1, "CONFLICT");
    // Always reserve in the same order, so that two sweeps cannot deadlock.
    let mut ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
    ids.sort_unstable();
    for id in ids {
        let reserve = quotes::Entity::update_many()
            .set(quotes::ActiveModel {
                sweep_tx: Set(Some(hash)),
                ..Default::default()
            })
            .filter(quotes::Column::Id.eq(id))
            .filter(sweepable());
        ensure!(reserve.exec(&db).await?.rows_affected == 1, "CONFLICT");
        sweep_intents::Entity::insert(sweep_intents::ActiveModel {
            batch: Set(batch),
            quote: Set(id.to_owned()),
            ..Default::default()
        })
        .exec_without_returning(&db)
        .await?;
    }
    db.commit().await?;
    // The transaction is saved, so the reconciler sends and follows it from here. Losing
    // contact with the node must not look like a sweep that never happened.
    if let Err(error) = broadcast(app, chain, batch, &raw, hash).await {
        tracing::warn!(chain, nonce, %error, "Sweep not accepted yet");
    }
    let (attempts, interval) = if live { (3, 1000) } else { (20, 100) };
    for _ in 0..attempts {
        match receipt(app, chain, batch, hash).await {
            Ok(Some(result)) => return Ok(result),
            Err(error) if error.to_string() == "REVERTED" => return Err(error),
            Ok(None) | Err(_) => {}
        }
        tokio::time::sleep(Duration::from_millis(interval)).await;
    }
    Ok(json!({"tx":hash,"pending":true}))
}

/// Close a transaction and let its unswept payments join another one.
async fn release(tx: &DatabaseTransaction, batch: Uuid, hash: Bytes32, state: &str) -> Result<()> {
    let failed_quote = if state == "failed" {
        let ids = held(batch)
            .select_only()
            .column(I::Quote)
            .into_tuple::<String>()
            .all(tx)
            .await?;
        (ids.len() == 1).then(|| ids[0].clone())
    } else {
        None
    };
    let quotes = held(batch).select_only().column(I::Quote).into_query();
    quotes::Entity::update_many()
        .set(quotes::ActiveModel {
            sweep_tx: Set(None),
            ..Default::default()
        })
        .filter(quotes::Column::SweepTx.eq(hash))
        .filter(quotes::Column::Id.in_subquery(quotes))
        .exec(tx)
        .await?;
    if let Some(id) = failed_quote {
        super::candidates::defer(tx, &[&id]).await?;
    }
    sweep_intents::Entity::update_many()
        .col_expr(I::ReleasedAt, Expr::current_timestamp())
        .filter(I::Batch.eq(batch))
        .filter(I::ReleasedAt.is_null())
        .exec(tx)
        .await?;
    sweep_transactions::Entity::update_many()
        .col_expr(T::State, Expr::val(state))
        .filter(T::Id.eq(batch))
        .filter(T::State.is_in(OUTSTANDING))
        .exec(tx)
        .await?;
    Ok(())
}

async fn broadcast(app: &App, chain: i32, batch: Uuid, raw: &[u8], hash: Bytes32) -> Result<()> {
    let reply = rpc(
        app,
        chain,
        "eth_sendRawTransaction",
        json!([hex::encode_prefixed(raw)]),
    )
    .await;
    let accepted = reply.as_ref().is_ok_and(|value| *value == json!(hash));
    let state = if accepted { "broadcast" } else { "unknown" };
    sweep_transactions::Entity::update_many()
        .col_expr(T::State, Expr::val(state))
        .filter(T::Id.eq(batch))
        .filter(T::State.is_in(OUTSTANDING))
        .exec(&app.db)
        .await?;
    ensure!(accepted, "RECEIPT_PENDING");
    Ok(())
}

async fn receipt(app: &App, chain: i32, batch: Uuid, hash: Bytes32) -> Result<Option<Value>> {
    let receipt = rpc(app, chain, "eth_getTransactionReceipt", json!([hash])).await?;
    if receipt.is_null() {
        return Ok(None);
    }
    ensure!(receipt["transactionHash"] == json!(hash), "RPC_ERROR");
    let failed = match receipt["status"].as_str() {
        Some("0x0") => true,
        Some("0x1") => false,
        _ => bail!("RPC_ERROR"),
    };
    // A successful batch can skip empty receivers without emitting Swept. Only
    // release those reservations once the scanner has covered the entire block.
    let height = i64::from_str_radix(field(&receipt, "blockNumber")?.trim_start_matches("0x"), 16)?;
    let tx = app.db.begin().await?;
    let used: U256 = field(&receipt, "gasUsed")?.parse()?;
    let price: U256 = field(&receipt, "effectiveGasPrice")?.parse()?;
    let l1: U256 = receipt["l1Fee"].as_str().unwrap_or("0x0").parse()?;
    sweep_transactions::Entity::update(sweep_transactions::ActiveModel {
        id: Set(batch),
        gas_used: Set(Some(used.to_string().parse()?)),
        cost: Set(Some((used * price + l1).to_string().parse()?)),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;
    rpc_networks::Entity::update(rpc_networks::ActiveModel {
        chain: Set(chain),
        gas_checked: Set(None),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;
    let covered = failed
        || cursor_state::Entity::find_by_id(chain)
            .filter(cursor_state::Column::Height.gte(height))
            .exists(&tx)
            .await?;
    if covered {
        let state = if failed { "failed" } else { "confirmed" };
        release(&tx, batch, hash, state).await?;
    }
    tx.commit().await?;
    ensure!(!failed, "REVERTED");
    Ok(Some(json!({"tx":hash,"gas":receipt["gasUsed"]})))
}

pub async fn observed(
    db: &DatabaseTransaction,
    chain: i32,
    quote: &str,
    hash: Bytes32,
) -> Result<()> {
    quotes::Entity::update_many()
        .set(quotes::ActiveModel {
            sweep_tx: Set(None),
            ..Default::default()
        })
        .filter(quotes::Column::Id.eq(quote))
        .filter(quotes::Column::SweepTx.eq(hash))
        .exec(db)
        .await?;
    // A swept event may also come from a transaction this gateway did not send.
    let Some(batch) = sweep_transactions::Entity::find()
        .filter(T::Chain.eq(chain))
        .filter(T::Hash.eq(hash))
        .one(db)
        .await?
        .map(|sent| sent.id)
    else {
        return Ok(());
    };
    sweep_intents::Entity::update_many()
        .col_expr(I::ReleasedAt, Expr::current_timestamp())
        .filter(I::Batch.eq(batch))
        .filter(I::Quote.eq(quote))
        .filter(I::ReleasedAt.is_null())
        .exec(db)
        .await?;
    if !held(batch).exists(db).await? {
        sweep_transactions::Entity::update_many()
            .col_expr(T::State, Expr::val("confirmed"))
            .filter(T::Id.eq(batch))
            .exec(db)
            .await?;
    }
    Ok(())
}

async fn reconcile(app: &App) -> Result<()> {
    let tx = app.db.begin().await?;
    let rows = sweep_transactions::Entity::find()
        .filter(T::State.is_in(OUTSTANDING))
        .filter(
            T::Chain.is_in(
                app.networks
                    .iter()
                    .filter(|net| net.runtime.running())
                    .map(|net| net.id),
            ),
        )
        .filter(sea_query::ExprTrait::lte(
            Expr::col(T::CheckAfter),
            Expr::current_timestamp(),
        ))
        .order_by_asc(T::CheckAfter)
        .limit(32)
        .lock_with_behavior(LockType::Update, LockBehavior::SkipLocked)
        .all(&tx)
        .await?;
    sweep_transactions::Entity::update_many()
        .col_expr(T::CheckAfter, from_now(30))
        .filter(T::Id.is_in(rows.iter().map(|row| row.id)))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    for sweep_transactions::Model {
        id: batch,
        chain,
        hash,
        signed_tx: raw,
        sender,
        nonce,
        ..
    } in rows
    {
        // This network was switched off. Its sweeps continue when it is configured again.
        if !app.networks.running(chain) {
            continue;
        }
        let result = async {
            if receipt(app, chain, batch, hash).await?.is_none()
                && rpc(app, chain, "eth_getTransactionByHash", json!([hash]))
                    .await?
                    .is_null()
            {
                // Another transaction from this wallet can take the nonce, for example one
                // sent by hand. Once that is final, this one can never be mined.
                let params = json!([sender, "finalized"]);
                let used = rpc(app, chain, "eth_getTransactionCount", params).await;
                if used.is_ok_and(|count| number(&count).is_ok_and(|count| count > nonce)) {
                    let tx = app.db.begin().await?;
                    release(&tx, batch, hash, "failed").await?;
                    tx.commit().await?;
                    tracing::warn!(chain, nonce, "Sweep replaced by another transaction");
                } else {
                    broadcast(app, chain, batch, &raw, hash).await?;
                }
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(err) = result {
            tracing::warn!(%batch,%err,"Sweep reconciliation delayed");
        }
    }
    Ok(())
}

pub async fn worker(app: App, mut stop: tokio::sync::watch::Receiver<bool>) {
    while !*stop.borrow() {
        if let Err(err) = reconcile(&app).await {
            tracing::warn!(%err, "Sweep reconciliation failed");
        }
        if crate::shared::sleep_or_stop(Duration::from_secs(5), &mut stop).await {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::{
        consensus::Transaction, eips::eip2718::Decodable2718, signers::local::PrivateKeySigner,
    };

    #[tokio::test]
    async fn signed_sweeps_are_bound_to_one_chain_and_the_executor() {
        let key = PrivateKeySigner::random();
        let fees = Fees::new(U256::from(12), U256::from(10)).unwrap();
        let mut request = json!({"from":key.address(),"to":Address::repeat_byte(2),"data":"0x1234",
            "gas":"0x5208","maxFeePerGas":fees.max,"maxPriorityFeePerGas":fees.tip});
        let raw = sign(&key, 8453, 7, &request).await.unwrap();
        let tx = TxEnvelope::decode_2718(&mut raw.as_slice()).unwrap();
        assert_eq!(*tx.tx_hash(), keccak256(&raw));
        assert_eq!(
            (tx.chain_id(), tx.nonce(), tx.gas_limit()),
            (Some(8453), 7, 21000)
        );
        assert_eq!(
            (tx.max_fee_per_gas(), tx.max_priority_fee_per_gas()),
            (22, Some(2))
        );
        assert_eq!(tx.to(), Some(Address::repeat_byte(2)));
        let signer = tx.as_eip1559().unwrap().recover_signer().unwrap();
        assert_eq!(signer, key.address());

        request["from"] = json!(Address::repeat_byte(3));
        assert!(sign(&key, 8453, 7, &request).await.is_err());
    }
}
