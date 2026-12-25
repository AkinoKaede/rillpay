use crate::{
    App, field,
    storage::{
        bytes::Address,
        entity::{assets, orders, quotes, receiver_observations, transfers, usd_rates},
    },
};
use anyhow::{Context, Result, ensure};
use bigdecimal::BigDecimal;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use chrono_tz::Tz;
use futures_util::TryStreamExt;
use sea_orm::{
    AccessMode, ColumnTrait, EntityTrait, IsolationLevel, JoinType, QueryFilter, QueryOrder,
    QuerySelect, RelationTrait, TransactionTrait,
    sea_query::{Expr, ExprTrait},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

type Time = DateTime<FixedOffset>;
pub(super) const QUIET_REASONS: [&str; 2] = ["unknown_asset", "asset_disabled"];
#[derive(Default)]
struct Totals {
    orders: u64,
    paid: u64,
    elapsed: i64,
    timed: i64,
    volume: BigDecimal,
    missing: u64,
    addresses: HashSet<Address>,
}
impl Totals {
    fn snapshot(&self) -> Value {
        json!({"orders":self.orders,"paid":self.paid,
            "seconds":self.elapsed.checked_div(self.timed),"active":self.addresses.len(),
            "volume":self.volume.to_plain_string(),"missing":self.missing})
    }
}
#[derive(Default)]
struct Bucket {
    orders: u64,
    paid: u64,
    volume: BigDecimal,
    groups: BTreeMap<String, BigDecimal>,
}
#[derive(Default)]
struct Distribution {
    count: u64,
    amount: BigDecimal,
    usd: Option<BigDecimal>,
}

pub async fn summary(app: &App, application_id: &str, d: &Value) -> Result<Value> {
    let parse = |key| DateTime::parse_from_rfc3339(field(d, key)?).context("INVALID_RANGE");
    let (start, end) = if d.get("start").is_none() && d.get("end").is_none() {
        let end = Utc::now().fixed_offset();
        (end - Duration::days(7), end)
    } else {
        (parse("start")?, parse("end")?)
    };
    ensure!(
        (0..=253402300799).contains(&start.timestamp())
            && (0..=253402300799).contains(&end.timestamp()),
        "INVALID_RANGE"
    );
    let span = end - start;
    ensure!(
        span > Duration::zero() && span <= Duration::days(367),
        "INVALID_RANGE"
    );
    let zone = d["timezone"]
        .as_str()
        .unwrap_or("UTC")
        .parse::<Tz>()
        .context("INVALID_TIMEZONE")?;
    let hourly = span <= Duration::hours(25);
    let key = |time: Time| {
        time.with_timezone(&zone)
            .format(if hourly { "%FT%H:00" } else { "%FT00:00" })
            .to_string()
    };
    let mut series = BTreeMap::<String, Bucket>::new();
    let mut tick = start;
    while tick < end {
        series.entry(key(tick)).or_default();
        tick = tick
            .checked_add_signed(Duration::hours(1))
            .context("INVALID_RANGE")?;
    }
    let mut current = Totals::default();
    let mut previous = Totals::default();
    let mut recent = vec![];
    let mut distribution = BTreeMap::<String, Distribution>::new();

    let group = d["group"].as_str().unwrap_or("asset");
    let since = start.checked_sub_signed(span).context("INVALID_RANGE")?;
    let db = app
        .db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?;
    // Project only the fields needed for each chart. Stream the full period
    // independently of the paginated order and transfer feeds.
    use receiver_observations::Column as Observation;
    use sea_orm::PaginatorTrait;
    // Unsolicited tokens stay in the payment history without triggering a dashboard alert.
    let mut review = receiver_observations::Entity::find()
        .filter(Observation::ApplicationId.eq(application_id))
        .filter(Observation::Observed.gte(start))
        .filter(Observation::Observed.lt(end))
        .filter(Observation::Resolution.is_null())
        .filter(Observation::Reason.is_not_in(QUIET_REASONS))
        .count(&db)
        .await?;
    {
        use orders::Column as O;
        let mut rows = orders::Entity::find()
            .filter(O::ApplicationId.eq(application_id))
            .filter(O::Kind.eq("payment"))
            .filter(O::Created.gte(since))
            .filter(O::Created.lt(end))
            .select_only()
            .columns([
                O::Created,
                O::PaidAt,
                O::Status,
                O::Id,
                O::Reference,
                O::Amount,
                O::Fiat,
                O::ExpiresAt,
            ])
            .order_by_desc(O::Created)
            .order_by_desc(O::Id)
            .into_tuple::<(
                Time,
                Option<Time>,
                String,
                String,
                String,
                BigDecimal,
                String,
                Option<Time>,
            )>()
            .stream(&db)
            .await?;
        while let Some((created, paid_at, status, id, reference, amount, fiat, expires_at)) =
            rows.try_next().await?
        {
            let totals = if created >= start {
                &mut current
            } else {
                &mut previous
            };
            totals.orders += 1;
            totals.paid += u64::from(status == "paid");
            if let Some(time) = paid_at {
                totals.timed += 1;
                totals.elapsed += std::cmp::max((time - created).num_seconds(), 0);
            }
            if created >= start {
                let point = series.entry(key(created)).or_default();
                point.orders += 1;
                point.paid += u64::from(status == "paid");
                if recent.len() < 10 {
                    recent.push(json!({"id":id,"reference":reference,"amount":amount.to_plain_string(),"fiat":fiat,"created":created,"status":status,"expires_at":expires_at}));
                }
            }
        }
    }
    {
        use transfers::Column as T;
        let mut rows = transfers::Entity::find()
            .inner_join(quotes::Entity)
            .join(JoinType::InnerJoin, quotes::Relation::Orders.def())
            .filter(T::ApplicationId.eq(application_id))
            .filter(T::Status.eq("confirmed").or(T::Resolution.is_null()))
            .filter(T::Observed.gte(since))
            .filter(T::Observed.lt(end))
            .select_only()
            .columns([
                T::Observed,
                T::Chain,
                T::Status,
                T::Amount,
                T::Value,
                T::UsdValue,
            ])
            .column(quotes::Column::Address)
            .column(quotes::Column::Asset)
            .column(orders::Column::Fiat)
            .into_tuple::<(
                Time,
                i32,
                String,
                BigDecimal,
                BigDecimal,
                Option<BigDecimal>,
                Address,
                String,
                String,
            )>()
            .stream(&db)
            .await?;
        while let Some((time, chain, status, amount, value, usd, address, asset, fiat)) =
            rows.try_next().await?
        {
            if status != "confirmed" {
                review += u64::from(time >= start && status == "review");
                continue;
            }
            let totals = if time >= start {
                &mut current
            } else {
                &mut previous
            };
            totals.addresses.insert(address);
            let usd = usd.or_else(|| (fiat == "USD").then_some(value));
            if let Some(v) = &usd {
                totals.volume += v;
            } else {
                totals.missing += 1;
            }
            if time < start {
                continue;
            }
            let label = match group {
                "address" => address.to_string(),
                "network" => chain.to_string(),
                _ => asset,
            };
            let item = distribution.entry(label.clone()).or_default();
            item.count += 1;
            item.amount += amount;
            if let Some(v) = usd {
                let point = series.entry(key(time)).or_default();
                point.volume += &v;
                *point.groups.entry(label).or_default() += &v;
                *item.usd.get_or_insert_default() += v;
            }
        }
    }
    let accumulating = orders::Entity::find()
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(orders::Column::Kind.eq("deposit"))
        .filter(Expr::col(orders::Column::Paid).gt(Expr::col(orders::Column::Credited)));
    let accumulating = PaginatorTrait::count(accumulating, &db).await?;
    let balances = quotes::Entity::find()
        .inner_join(orders::Entity)
        .inner_join(assets::Entity)
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(quotes::Column::Balance.gt(0))
        .filter(quotes::Column::SweepTx.is_null());
    let addresses = balances
        .clone()
        .select_only()
        .column_as(
            Expr::col((quotes::Entity, quotes::Column::Address)).count_distinct(),
            "addresses",
        )
        .into_tuple::<i64>()
        .one(&db)
        .await?;
    let balances = balances
        .select_only()
        .column(assets::Column::Symbol)
        .column_as(quotes::Column::Balance.sum(), "balance")
        .group_by(assets::Column::Symbol)
        .into_tuple::<(String, BigDecimal)>()
        .all(&db)
        .await?;
    let rates = usd_rates::Entity::find().all(&db).await?;
    let failed_webhooks = crate::webhooks::exhausted(&db, application_id).await?;
    db.commit().await?;
    let mut pending = BigDecimal::default();
    let mut missing = 0;
    let mut priced_at = None;
    for (symbol, balance) in balances {
        if let Some(rate) = rates.iter().find(|r| r.coin == symbol && r.rate > 0) {
            pending += balance / &rate.rate;
            priced_at = rate.updated.or(priced_at);
        } else {
            missing += 1;
        }
    }
    let series:Vec<_>=series.into_iter().map(|(key,b)|json!({"bucket":key,"orders":b.orders,"paid":b.paid,
        "volume":b.volume.to_plain_string(),"groups":b.groups.into_iter().map(|(k,v)|(k,v.to_plain_string())).collect::<BTreeMap<_,_>>() })).collect();
    let mut distribution: Vec<_> = distribution.into_iter().collect();
    distribution.sort_by(|a, b| b.1.usd.cmp(&a.1.usd));
    let distribution:Vec<_>=distribution.into_iter().map(|(label,r)|json!({"label":label,"transfers":r.count,
        "amount":(group=="asset").then(||r.amount.to_plain_string()),"usd":r.usd.map(|v|v.to_plain_string())})).collect();
    Ok(
        json!({"current":current.snapshot(),"previous":previous.snapshot(),"review":review,"accumulating":accumulating,"failed_webhooks":failed_webhooks,
        "recent":recent,"series":series,"distribution":distribution,"networks":crate::blockchain::pool::status(app).await?,
        "pending":{"usd":pending.to_plain_string(),"addresses":addresses,"missing":missing,"priced_at":priced_at}}),
    )
}
