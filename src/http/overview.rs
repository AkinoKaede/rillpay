use crate::{
    App, hosted,
    storage::bytes::{Address, Bytes32},
    storage::entity::{
        applications, assets, config, cursor_state, market, orders, quotes, rates as fixed,
        receiver_observations, transfers,
    },
};
use anyhow::{Context, Result, ensure};
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect,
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
    use receiver_observations::Column as Observation;
    let mut observations =
        receiver_observations::Entity::find().filter(Observation::ApplicationId.eq(application_id));
    let mut payments =
        transfers::Entity::find().filter(transfers::Column::ApplicationId.eq(application_id));
    let search = d["search"].as_str().unwrap_or("").trim();
    ensure!(search.len() <= 128, "INVALID_INPUT");
    if !search.is_empty() {
        if d["search_payments"] == true {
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
        Some("paid") => feed = feed.filter(orders::Column::Status.eq("paid")),
        Some("accumulating") => {
            feed = feed
                .filter(Expr::col(orders::Column::Paid).gt(Expr::col(orders::Column::Credited)));
        }
        Some(status @ ("review" | "confirmed")) => {
            payments = payments.filter(transfers::Column::Status.eq(status));
        }
        _ => {}
    }
    if let Some(cursor) = d["cursor"].as_str().filter(|s| !s.is_empty()) {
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
    let orders=feed.order_by_desc(orders::Column::Created).order_by_desc(orders::Column::Id)
 .limit(50).all(db).await?.into_iter().map(|order|{
 json!({
 "id":order.id,"reference":order.reference,"token":order.token,"kind":order.kind,
 "deposit_precision":order.deposit_precision,"fiat":order.fiat,"amount":order.amount.to_plain_string(),"paid":order.paid.normalized().to_plain_string(),
 "credited":order.credited.normalized().to_plain_string(),"status":order.status,"created":order.created})
 }).collect::<Vec<_>>();
    let mut receipts = Vec::new();
    let rows = payments
        .order_by_desc(transfers::Column::Observed)
        .order_by_asc(transfers::Column::Tx)
        .order_by_asc(transfers::Column::Idx)
        .limit(50)
        .find_also_related(quotes::Entity)
        .all(db)
        .await?;
    for (transfer, quote) in rows {
        let quote = quote.context("NOT_FOUND")?;
        receipts.push((
            transfer.observed,
            json!({
                "chain":transfer.chain,"tx":transfer.tx,"idx":transfer.idx,
                "amount":transfer.amount.normalized().to_plain_string(),
                "value":transfer.value.normalized().to_plain_string(),"status":transfer.status,
                "observed":transfer.observed,"asset":quote.asset,
                "order_id":quote.order_id,"address":quote.address
            }),
        ));
    }
    if filter["status"] != "confirmed" {
        for row in observations
            .order_by_desc(Observation::Observed)
            .order_by_asc(Observation::Tx)
            .order_by_asc(Observation::Idx)
            .limit(50)
            .all(db)
            .await?
        {
            receipts.push((
                row.observed,
                json!({
                    "chain":row.chain,"tx":row.tx,"idx":row.idx,"observed":row.observed,
                    "amount":row.amount.map(|n|n.normalized().to_plain_string()),
                    "units":row.units.to_plain_string(),"value":null,"status":"review",
                    "asset":row.asset,"reason":row.reason,"contract":row.contract,
                    "order_id":row.order_id,"address":row.address
                }),
            ));
        }
    }
    receipts.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    let transfers: Vec<_> = receipts.into_iter().take(50).map(|(_, row)| row).collect();
    let assets = assets::Entity::find()
        .filter(assets::Column::Archived.eq(false))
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
    let network = app.networks.shared()?;
    let chains = cursor_state::Entity::find()
        .order_by_asc(cursor_state::Column::Chain)
        .all(db)
        .await?;
    Ok(
        json!({"applications":applications,"orders":orders,"transfers":transfers,"assets":assets,"rates":rates,"config":config,"market":market,"balances":balances,"chains":chains,"networks":app.networks.iter().map(|n|n.id).collect::<Vec<_>>(),"network":{"deployer":network["deployer"],"factory":network["factory"],"registry":network["registry"]}}),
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
