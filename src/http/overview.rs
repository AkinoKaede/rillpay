use crate::{
    App, hosted,
    storage::bytes::{Address, Bytes32},
    storage::entity::{
        applications, assets, config, cursor_state, market, orders, quotes, rates as fixed,
        receiver_observations, rpc_networks, transfers,
    },
};
use anyhow::{Context, Result, ensure};
use sea_orm::{
    AccessMode, ColumnTrait, Condition, EntityTrait, IsolationLevel, QueryFilter, QueryOrder,
    QuerySelect, TransactionTrait,
    sea_query::{Expr, ExprTrait, extension::postgres::PgExpr},
};
use serde_json::{Value, json};

fn contains_pattern(search: &str) -> String {
    let escaped = search
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

/// Rows per page of orders or payments.
const PAGE: usize = 50;

/// Position in the merged payment list, newest first. Transfers sort before
/// observations of the same time because their keys are independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PaymentCursor {
    observed: std::cmp::Reverse<chrono::DateTime<chrono::Utc>>,
    observation: bool,
    chain: i32,
    tx: Bytes32,
    idx: i32,
}

impl PaymentCursor {
    fn encode(&self) -> String {
        let time = self.observed.0.timestamp_micros();
        let source = u8::from(self.observation);
        format!("{time}.{source}.{}.{}.{}", self.chain, self.tx, self.idx)
    }

    fn decode(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let cursor = Self {
            observed: std::cmp::Reverse(chrono::DateTime::from_timestamp_micros(
                parts.next()?.parse().ok()?,
            )?),
            observation: match parts.next()? {
                "0" => false,
                "1" => true,
                _ => return None,
            },
            chain: parts.next()?.parse().ok()?,
            tx: parts.next()?.parse().ok()?,
            idx: parts.next()?.parse().ok()?,
        };
        parts.next().is_none().then_some(cursor)
    }

    /// Rows of one source that come after this position.
    fn after<C: ColumnTrait>(&self, observation: bool, time: C, key: [C; 3]) -> Condition {
        let older = Condition::any().add(time.lt(self.observed.0));
        match observation.cmp(&self.observation) {
            std::cmp::Ordering::Less => older,
            std::cmp::Ordering::Greater => older.add(time.eq(self.observed.0)),
            std::cmp::Ordering::Equal => {
                older.add(Condition::all().add(time.eq(self.observed.0)).add(
                    Expr::tuple(key.map(|column| Expr::col(column.as_column_ref()))).gt(
                        Expr::tuple([
                            Expr::val(self.chain),
                            Expr::val(self.tx),
                            Expr::val(self.idx),
                        ]),
                    ),
                ))
            }
        }
    }
}

pub(super) fn order_matches(search: &str) -> Condition {
    let pattern = contains_pattern(search);
    Condition::any()
        .add(Expr::col((orders::Entity, orders::Column::Id)).ilike(pattern.clone()))
        .add(Expr::col((orders::Entity, orders::Column::Reference)).ilike(pattern))
}

pub async fn overview(app: &App, user: &Value, application_id: &str, d: &Value) -> Result<Value> {
    let db = &app.db;
    let owner = user["role"] == "owner";
    let mut query = applications::Entity::find();
    if !owner {
        query = query.filter(applications::Column::Id.eq(application_id));
    }
    let applications = query
        .order_by_desc(applications::Column::Id.eq(crate::shared::DEFAULT_APPLICATION))
        .order_by_asc(applications::Column::Id)
        .limit(500)
        .all(db)
        .await?
        .into_iter()
        .map(|entry| {
            json!({
            "id":entry.id,"name":entry.name,"enabled":entry.enabled,
            "deposit_currency":entry.deposit_currency,"deposit_precision":entry.deposit_precision,
            "deposit_convert":entry.deposit_convert,"keyed":entry.api_key.is_some(),"webhook":entry.webhook,
            "ip_allowlist":owner.then_some(entry.ip_allowlist)
            })
        })
        .collect::<Vec<_>>();
    ensure!(
        applications.iter().any(|v| v["id"] == application_id),
        "NOT_FOUND"
    );
    let kind = if d["kind"] == "deposit" {
        "deposit"
    } else {
        "payment"
    };
    let mut feed = orders::Entity::find()
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(orders::Column::Kind.eq(kind));
    let filter = &d["filter"];
    // Orders and payments page separately because their cursors differ.
    let paging_payments = d["search_payments"] == true;
    use receiver_observations::Column as Observation;
    let mut observations =
        receiver_observations::Entity::find().filter(Observation::ApplicationId.eq(application_id));
    let mut payments =
        transfers::Entity::find().filter(transfers::Column::ApplicationId.eq(application_id));
    let search = d["search"].as_str().unwrap_or("").trim();
    ensure!(search.len() <= 128, "INVALID_INPUT");
    if !search.is_empty() {
        if paging_payments {
            if let Ok(tx) = search.parse::<Bytes32>() {
                payments = payments.filter(transfers::Column::Tx.eq(tx));
                observations = observations.filter(Observation::Tx.eq(tx));
            } else if let Ok(address) = search.parse::<Address>() {
                payments = payments.filter(quotes::Column::Address.eq(address));
                observations = observations.filter(Observation::Address.eq(address));
            } else {
                let pattern = contains_pattern(search);
                payments = payments.filter(
                    Expr::col((quotes::Entity, quotes::Column::OrderId)).ilike(pattern.clone()),
                );
                observations = observations.filter(Expr::col(Observation::OrderId).ilike(pattern));
            }
        } else {
            feed = feed.filter(order_matches(search));
        }
    }
    if let Some(id) = filter["id"].as_str() {
        ensure!(crate::shared::is_order_id(id), "NOT_FOUND");
        feed = feed.filter(orders::Column::Id.eq(id));
        payments = payments.filter(quotes::Column::OrderId.eq(id));
        observations = observations.filter(Observation::OrderId.eq(id));
    }
    if let (Some(start), Some(end)) = (filter["start"].as_str(), filter["end"].as_str()) {
        let start = chrono::DateTime::parse_from_rfc3339(start).context("INVALID_RANGE")?;
        let end = chrono::DateTime::parse_from_rfc3339(end).context("INVALID_RANGE")?;
        feed = feed
            .filter(orders::Column::Created.gte(start))
            .filter(orders::Column::Created.lt(end));
        observations = observations
            .filter(Observation::Observed.gte(start))
            .filter(Observation::Observed.lt(end));
        payments = payments
            .filter(transfers::Column::Observed.gte(start))
            .filter(transfers::Column::Observed.lt(end));
    }
    match filter["status"].as_str() {
        Some(status @ ("paid" | "closed")) => {
            feed = feed.filter(orders::Column::Status.eq(status));
        }
        // An order stays open in storage after it expires, so split it here.
        Some("open") => {
            feed = feed.filter(orders::Column::Status.eq("open")).filter(
                Condition::any()
                    .add(orders::Column::ExpiresAt.is_null())
                    .add(orders::Column::ExpiresAt.gt(chrono::Utc::now())),
            );
        }
        Some("expired") => {
            feed = feed
                .filter(orders::Column::Status.eq("open"))
                .filter(orders::Column::ExpiresAt.lte(chrono::Utc::now()));
        }
        Some("accumulating") => {
            feed = feed
                .filter(Expr::col(orders::Column::Paid).gt(Expr::col(orders::Column::Credited)));
        }
        Some(status @ ("review" | "attention" | "ignored")) => {
            payments = payments.filter(transfers::Column::Status.eq("review"));
            if status == "ignored" {
                payments = payments.filter(transfers::Column::Resolution.is_not_null());
                observations = observations.filter(Observation::Resolution.is_not_null());
            } else {
                payments = payments.filter(transfers::Column::Resolution.is_null());
                observations = observations.filter(Observation::Resolution.is_null());
            }
            if status == "attention" {
                observations = observations
                    .filter(Observation::Reason.is_not_in(super::dashboard::QUIET_REASONS));
            }
        }
        Some("confirmed") => {
            payments = payments.filter(transfers::Column::Status.eq("confirmed"));
        }
        Some(_) => anyhow::bail!("INVALID_INPUT"),
        None => {}
    }
    let cursor = d["cursor"].as_str().filter(|s| !s.is_empty());
    if let Some(cursor) = cursor.filter(|_| paging_payments) {
        use transfers::Column as Transfer;
        let last = PaymentCursor::decode(cursor).context("INVALID_CURSOR")?;
        payments = payments.filter(last.after(
            false,
            Transfer::Observed,
            [Transfer::Chain, Transfer::Tx, Transfer::Idx],
        ));
        observations = observations.filter(last.after(
            true,
            Observation::Observed,
            [Observation::Chain, Observation::Tx, Observation::Idx],
        ));
    } else if let Some(cursor) = cursor {
        let last = orders::Entity::find_by_id(cursor)
            .filter(orders::Column::ApplicationId.eq(application_id))
            .one(db)
            .await?
            .context("INVALID_CURSOR")?;
        feed = feed.filter(
            Expr::tuple([
                Expr::col(orders::Column::Created),
                Expr::col(orders::Column::Id),
            ])
            .lt(Expr::tuple([Expr::val(last.created), Expr::val(last.id)])),
        );
    }
    let mut rows = feed
        .order_by_desc(orders::Column::Created)
        .order_by_desc(orders::Column::Id)
        .limit(PAGE as u64 + 1)
        .all(db)
        .await?;
    let more_orders = rows.len() > PAGE;
    rows.truncate(PAGE);
    let next_order = rows
        .last()
        .filter(|_| more_orders)
        .map(|order| order.id.clone());
    let orders=rows.into_iter().map(|order|{
 json!({
 "id":order.id,"reference":order.reference,"token":order.token,"kind":order.kind,
 "deposit_precision":order.deposit_precision,"fiat":order.fiat,"amount":order.amount.to_plain_string(),"paid":order.paid.normalized().to_plain_string(),
 "credited":order.credited.normalized().to_plain_string(),"status":order.status,"created":order.created,"expires_at":order.expires_at})
 }).collect::<Vec<_>>();
    let mut receipts = Vec::new();
    // Approval can move an observation into transfers between the two reads.
    let snapshot = db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?;
    let rows = payments
        .order_by_desc(transfers::Column::Observed)
        .order_by_asc(transfers::Column::Chain)
        .order_by_asc(transfers::Column::Tx)
        .order_by_asc(transfers::Column::Idx)
        .limit(PAGE as u64 + 1)
        .find_also_related(quotes::Entity)
        .all(&snapshot)
        .await?;
    for (transfer, quote) in rows {
        let quote = quote.context("NOT_FOUND")?;
        receipts.push((
            PaymentCursor {
                observed: std::cmp::Reverse(transfer.observed.to_utc()),
                observation: false,
                chain: transfer.chain,
                tx: transfer.tx,
                idx: transfer.idx,
            },
            json!({
                "chain":transfer.chain,"tx":transfer.tx,"idx":transfer.idx,
                "amount":transfer.amount.normalized().to_plain_string(),
                "value":transfer.value.normalized().to_plain_string(),
                "status":if transfer.status == "review" && transfer.resolution.is_some() {"ignored"} else {&transfer.status},
                "resolution":transfer.resolution.filter(|_| owner),
                "observed":transfer.observed,"asset":quote.asset,
                "order_id":quote.order_id,"address":quote.address
            }),
        ));
    }
    if filter["status"] != "confirmed" {
        for row in observations
            .order_by_desc(Observation::Observed)
            .order_by_asc(Observation::Chain)
            .order_by_asc(Observation::Tx)
            .order_by_asc(Observation::Idx)
            .limit(PAGE as u64 + 1)
            .all(&snapshot)
            .await?
        {
            receipts.push((
                PaymentCursor {
                    observed: std::cmp::Reverse(row.observed.to_utc()),
                    observation: true,
                    chain: row.chain,
                    tx: row.tx,
                    idx: row.idx,
                },
                json!({
                    "chain":row.chain,"tx":row.tx,"idx":row.idx,"observed":row.observed,
                    "amount":row.amount.map(|n|n.normalized().to_plain_string()),
                    "units":row.units.to_plain_string(),"value":null,"status":if row.resolution.is_some() {"ignored"} else {"review"},
                    "resolution":row.resolution.filter(|_| owner),
                    "asset":row.asset,"reason":row.reason,"contract":row.contract,
                    "order_id":row.order_id,"address":row.address
                }),
            ));
        }
    }
    snapshot.commit().await?;
    receipts.sort_by_key(|(position, _)| *position);
    let more_payments = receipts.len() > PAGE;
    receipts.truncate(PAGE);
    let next = if paging_payments {
        receipts
            .last()
            .filter(|_| more_payments)
            .map(|(position, _)| position.encode())
    } else {
        next_order
    };
    let transfers: Vec<_> = receipts.into_iter().map(|(_, row)| row).collect();
    let assets = assets::Entity::find()
        .filter(assets::Column::Archived.eq(false))
        .filter(assets::Column::Chain.ne(crate::networks::RETIRED_BLAST))
        .order_by_asc(assets::Column::Chain)
        .order_by_asc(assets::Column::Contract)
        .limit(500)
        .all(db)
        .await?
        .into_iter()
        .map(|a| {
            let mut v = json!(a);
            v["connected"] = json!(hosted::connected(&a));
            v["preset"] = json!(crate::payments::receivers::is_preset(&a.id));
            v
        })
        .collect::<Vec<_>>();
    let config = config::Entity::find_by_id(true)
        .one(db)
        .await?
        .context("NO_CONFIG")?;
    let rates = fixed::Entity::find()
        .filter(fixed::Column::Mode.eq(&config.mode))
        .order_by_asc(fixed::Column::Fiat)
        .order_by_asc(fixed::Column::Coin)
        .limit(500)
        .all(db)
        .await?
        .into_iter()
        .map(|r| json!({"fiat":r.fiat,"coin":r.coin,"rate":r.rate.to_plain_string()}))
        .collect::<Vec<_>>();
    let market = market_summary(app, &config, d["include_prices"] == true).await?;
    let balances=quotes::Entity::find().inner_join(orders::Entity)
 .filter(orders::Column::ApplicationId.eq(application_id)).filter(quotes::Column::Balance.gt(0)).filter(quotes::Column::SweepTx.is_null())
 .order_by_asc(quotes::Column::Asset).order_by_desc(quotes::Column::Balance).limit(100).all(db).await?
 .into_iter().map(|q|json!({"id":q.id,"asset":q.asset,"address":q.address,"balance":q.balance.normalized().to_plain_string(),"order_id":q.order_id,"sweep_retry_at":q.sweep_retry_at.filter(|at| *at > chrono::Utc::now())})).collect::<Vec<_>>();
    let settings = rpc_networks::Entity::find()
        .order_by_asc(rpc_networks::Column::Chain)
        .all(db)
        .await?
        .into_iter()
        .filter(|row| app.networks.contains(row.chain))
        .map(|row| json!({"chain":row.chain,"display_name":row.display_name}))
        .collect::<Vec<_>>();
    let network = app.networks.shared()?;
    let chains = cursor_state::Entity::find()
        .filter(cursor_state::Column::Chain.ne(crate::networks::RETIRED_BLAST))
        .order_by_asc(cursor_state::Column::Chain)
        .all(db)
        .await?;
    Ok(
        json!({"applications":applications,"orders":orders,"transfers":transfers,"next":next,"assets":assets,"rates":rates,"config":config,"market":market,"balances":balances,"chains":chains,"networks":app.networks.iter().map(|n|n.id).collect::<Vec<_>>(),"network_settings":settings,"network":{"deployer":network["deployer"],"factory":network["factory"],"registry":network["registry"]}}),
    )
}

async fn market_summary(
    app: &App,
    config: &config::Model,
    include_prices: bool,
) -> Result<Vec<Value>> {
    use market::Column as M;
    let mut query = market::Entity::find()
        .select_only()
        .columns([M::Fiat, M::Updated]);
    let mut symbols = std::collections::HashSet::new();
    if include_prices && config.mode == "auto" {
        symbols.extend(
            assets::Entity::find()
                .select_only()
                .column(assets::Column::Symbol)
                .distinct()
                .filter(assets::Column::Archived.eq(false))
                .into_tuple::<String>()
                .all(&app.db)
                .await?,
        );
        query = query.column(M::Prices);
    } else {
        query = query.column_as(Expr::val(Value::Null), "prices");
    }
    let rows = query
        .order_by_asc(M::Fiat)
        .limit(128)
        .into_tuple::<(String, chrono::DateTime<chrono::FixedOffset>, Value)>()
        .all(&app.db)
        .await?;
    let cutoff = chrono::Utc::now() - chrono::Duration::seconds(i64::from(config.ttl));
    let mut result = Vec::with_capacity(rows.len());
    for (fiat, updated, mut prices) in rows {
        if let Some(values) = prices.as_object_mut() {
            values.retain(|symbol, _| symbols.contains(symbol));
            if values.is_empty() {
                prices = Value::Null;
            }
        }
        result.push(json!({
            "fiat": fiat, "updated": updated, "stale": updated < cutoff, "prices": prices
        }));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payment_cursors_round_trip_and_reject_other_text() {
        let cursor = PaymentCursor {
            observed: std::cmp::Reverse(
                chrono::DateTime::from_timestamp_micros(1_766_653_200_123_456).unwrap(),
            ),
            observation: true,
            chain: 8453,
            tx: Bytes32(alloy::primitives::B256::repeat_byte(7)),
            idx: 3,
        };
        let text = cursor.encode();
        assert_eq!(PaymentCursor::decode(&text), Some(cursor));
        assert_eq!(PaymentCursor::decode(&format!("{text}.1")), None);
        assert_eq!(PaymentCursor::decode("pay_123"), None);
    }

    #[test]
    fn payments_sort_newest_first_with_transfers_before_observations() {
        let at = |seconds, observation| PaymentCursor {
            observed: std::cmp::Reverse(chrono::DateTime::from_timestamp(seconds, 0).unwrap()),
            observation,
            chain: 1,
            tx: Bytes32(alloy::primitives::B256::ZERO),
            idx: 0,
        };
        let mut rows = [at(1, false), at(2, true), at(2, false)];
        rows.sort();
        assert_eq!(rows, [at(2, false), at(2, true), at(1, false)]);
    }
}
