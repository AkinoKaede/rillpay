use crate::{
    App, field,
    storage::{
        bytes::Address,
        entity::{assets, orders, quotes, receiver_observations, usd_rates},
    },
};
use anyhow::{Context, Result, ensure};
use bigdecimal::BigDecimal;
use chrono::{DateTime, Duration, FixedOffset, Utc};
use chrono_tz::Tz;
use sea_orm::{
    AccessMode, ColumnTrait, DatabaseBackend, EntityTrait, FromQueryResult, IsolationLevel,
    PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Statement, TransactionTrait,
    sea_query::{Expr, ExprTrait},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Time = DateTime<FixedOffset>;
pub(super) const QUIET_REASONS: [&str; 2] = ["unknown_asset", "asset_disabled"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupBy {
    Asset,
    Network,
    Address,
}

impl GroupBy {
    fn from_param(value: Option<&str>) -> Self {
        match value {
            Some("address") => Self::Address,
            Some("network") => Self::Network,
            _ => Self::Asset,
        }
    }
}

#[derive(Default)]
struct Totals {
    orders: u64,
    paid: u64,
    elapsed: i64,
    timed: i64,
    volume: BigDecimal,
    missing: u64,
    active: u64,
}

impl Totals {
    fn snapshot(&self) -> Value {
        json!({
            "orders": self.orders,
            "paid": self.paid,
            "seconds": self.elapsed.checked_div(self.timed),
            "active": self.active,
            "volume": self.volume.to_plain_string(),
            "missing": self.missing,
        })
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

#[derive(FromQueryResult)]
struct OrderPeriodRow {
    is_current: bool,
    orders: i64,
    paid: i64,
    timed: i64,
    elapsed: i64,
}

#[derive(FromQueryResult)]
struct OrderBucketRow {
    bucket: String,
    orders: i64,
    paid: i64,
}

#[derive(FromQueryResult)]
struct TransferPeriodRow {
    is_current: bool,
    volume: BigDecimal,
    missing: i64,
    active: i64,
}

#[derive(FromQueryResult)]
struct ReviewCountRow {
    review: i64,
}

#[derive(FromQueryResult)]
struct TransferSeriesRow {
    bucket: String,
    label_text: Option<String>,
    label_chain: Option<i32>,
    label_address: Option<Address>,
    volume: BigDecimal,
}

#[derive(FromQueryResult)]
struct DistributionRow {
    label_text: Option<String>,
    label_chain: Option<i32>,
    label_address: Option<Address>,
    count: i64,
    amount: BigDecimal,
    usd: Option<BigDecimal>,
}

fn format_label(
    group: GroupBy,
    text: Option<String>,
    chain: Option<i32>,
    address: Option<Address>,
) -> String {
    match group {
        GroupBy::Address => address.map_or_else(String::new, |a| a.to_string()),
        GroupBy::Network => chain.map_or_else(String::new, |c| c.to_string()),
        GroupBy::Asset => text.unwrap_or_default(),
    }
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

    let group = GroupBy::from_param(d["group"].as_str());
    let since = start.checked_sub_signed(span).context("INVALID_RANGE")?;
    let tz_name = zone.name().to_string();
    let (trunc_unit, bucket_fmt) = if hourly {
        ("hour", r#"YYYY-MM-DD"T"HH24:00"#)
    } else {
        ("day", r#"YYYY-MM-DD"T"00:00"#)
    };

    let db = app
        .db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?;

    // Unsolicited tokens stay in the payment history without triggering a dashboard alert.
    use receiver_observations::Column as Observation;
    let mut review = receiver_observations::Entity::find()
        .filter(Observation::ApplicationId.eq(application_id))
        .filter(Observation::Observed.gte(start))
        .filter(Observation::Observed.lt(end))
        .filter(Observation::Resolution.is_null())
        .filter(Observation::Reason.is_not_in(QUIET_REASONS))
        .count(&db)
        .await?;

    let mut current = Totals::default();
    let mut previous = Totals::default();

    // 1. Order totals for current and previous windows (pushed down to SQL).
    let order_periods = OrderPeriodRow::find_by_statement(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT
            (created >= $2) AS is_current,
            COUNT(*)::BIGINT AS orders,
            COUNT(*) FILTER (WHERE status = 'paid')::BIGINT AS paid,
            COUNT(paid_at)::BIGINT AS timed,
            COALESCE(
                SUM(GREATEST(FLOOR(EXTRACT(EPOCH FROM (paid_at - created)))::BIGINT, 0))
                    FILTER (WHERE paid_at IS NOT NULL),
                0
            )::BIGINT AS elapsed
         FROM orders
         WHERE application_id = $1
           AND kind = 'payment'
           AND created >= $3
           AND created < $4
         GROUP BY (created >= $2)",
        [
            application_id.into(),
            start.into(),
            since.into(),
            end.into(),
        ],
    ))
    .all(&db)
    .await?;
    for row in order_periods {
        let totals = if row.is_current {
            &mut current
        } else {
            &mut previous
        };
        totals.orders = row.orders as u64;
        totals.paid = row.paid as u64;
        totals.timed = row.timed;
        totals.elapsed = row.elapsed;
    }

    // 2. Order series buckets for the current window.
    let order_buckets_sql = format!(
        "SELECT
            to_char(date_trunc('{trunc_unit}', created AT TIME ZONE $4), '{bucket_fmt}') AS bucket,
            COUNT(*)::BIGINT AS orders,
            COUNT(*) FILTER (WHERE status = 'paid')::BIGINT AS paid
         FROM orders
         WHERE application_id = $1
           AND kind = 'payment'
           AND created >= $2
           AND created < $3
         GROUP BY 1"
    );
    let order_buckets = OrderBucketRow::find_by_statement(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        order_buckets_sql,
        [
            application_id.into(),
            start.into(),
            end.into(),
            tz_name.clone().into(),
        ],
    ))
    .all(&db)
    .await?;
    for row in order_buckets {
        let point = series.entry(row.bucket).or_default();
        point.orders = row.orders as u64;
        point.paid = row.paid as u64;
    }

    // 3. Most recent 10 payment orders in the current window.
    use orders::Column as O;
    let recent: Vec<Value> = orders::Entity::find()
        .filter(O::ApplicationId.eq(application_id))
        .filter(O::Kind.eq("payment"))
        .filter(O::Created.gte(start))
        .filter(O::Created.lt(end))
        .select_only()
        .columns([
            O::Id,
            O::Reference,
            O::Amount,
            O::Fiat,
            O::Created,
            O::Status,
            O::ExpiresAt,
        ])
        .order_by_desc(O::Created)
        .order_by_desc(O::Id)
        .limit(10)
        .into_tuple::<(
            String,
            String,
            BigDecimal,
            String,
            Time,
            String,
            Option<Time>,
        )>()
        .all(&db)
        .await?
        .into_iter()
        .map(
            |(id, reference, amount, fiat, created, status, expires_at)| {
                json!({
                    "id": id,
                    "reference": reference,
                    "amount": amount.to_plain_string(),
                    "fiat": fiat,
                    "created": created,
                    "status": status,
                    "expires_at": expires_at,
                })
            },
        )
        .collect();

    // 4. Unresolved review transfers count in the current window.
    let review_transfers = ReviewCountRow::find_by_statement(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT COUNT(*)::BIGINT AS review
         FROM transfers t
         INNER JOIN quotes q ON t.quote = q.id
         INNER JOIN orders o ON q.order_id = o.id
         WHERE t.application_id = $1
           AND t.status = 'review'
           AND t.resolution IS NULL
           AND t.observed >= $2
           AND t.observed < $3",
        [application_id.into(), start.into(), end.into()],
    ))
    .one(&db)
    .await?
    .map_or(0, |row| row.review as u64);
    review += review_transfers;

    // 5. Confirmed transfer totals for current and previous windows.
    let transfer_periods = TransferPeriodRow::find_by_statement(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT
            (t.observed >= $2) AS is_current,
            COALESCE(
                SUM(COALESCE(t.usd_value, CASE WHEN o.fiat = 'USD' THEN t.value ELSE NULL END)),
                0::NUMERIC
            ) AS volume,
            COUNT(*) FILTER (
                WHERE COALESCE(t.usd_value, CASE WHEN o.fiat = 'USD' THEN t.value ELSE NULL END) IS NULL
            )::BIGINT AS missing,
            COUNT(DISTINCT q.address)::BIGINT AS active
         FROM transfers t
         INNER JOIN quotes q ON t.quote = q.id
         INNER JOIN orders o ON q.order_id = o.id
         WHERE t.application_id = $1
           AND t.status = 'confirmed'
           AND t.observed >= $3
           AND t.observed < $4
         GROUP BY (t.observed >= $2)",
        [
            application_id.into(),
            start.into(),
            since.into(),
            end.into(),
        ],
    ))
    .all(&db)
    .await?;
    for row in transfer_periods {
        let totals = if row.is_current {
            &mut current
        } else {
            &mut previous
        };
        totals.volume = row.volume;
        totals.missing = row.missing as u64;
        totals.active = row.active as u64;
    }

    // 6. Transfer series buckets & distribution grouped by asset / network / address.
    let (label_select, label_group) = match group {
        GroupBy::Address => (
            "NULL::TEXT AS label_text, NULL::INTEGER AS label_chain, q.address AS label_address",
            "q.address",
        ),
        GroupBy::Network => (
            "NULL::TEXT AS label_text, t.chain AS label_chain, NULL::BYTEA AS label_address",
            "t.chain",
        ),
        GroupBy::Asset => (
            "q.asset AS label_text, NULL::INTEGER AS label_chain, NULL::BYTEA AS label_address",
            "q.asset",
        ),
    };

    let transfer_series_sql = format!(
        "SELECT
            to_char(date_trunc('{trunc_unit}', t.observed AT TIME ZONE $4), '{bucket_fmt}') AS bucket,
            {label_select},
            SUM(COALESCE(t.usd_value, CASE WHEN o.fiat = 'USD' THEN t.value ELSE NULL END)) AS volume
         FROM transfers t
         INNER JOIN quotes q ON t.quote = q.id
         INNER JOIN orders o ON q.order_id = o.id
         WHERE t.application_id = $1
           AND t.status = 'confirmed'
           AND t.observed >= $2
           AND t.observed < $3
           AND COALESCE(t.usd_value, CASE WHEN o.fiat = 'USD' THEN t.value ELSE NULL END) IS NOT NULL
         GROUP BY 1, {label_group}"
    );
    let transfer_series = TransferSeriesRow::find_by_statement(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        transfer_series_sql,
        [
            application_id.into(),
            start.into(),
            end.into(),
            tz_name.into(),
        ],
    ))
    .all(&db)
    .await?;
    for row in transfer_series {
        let label = format_label(group, row.label_text, row.label_chain, row.label_address);
        let point = series.entry(row.bucket).or_default();
        point.volume += &row.volume;
        *point.groups.entry(label).or_default() += row.volume;
    }

    let distribution_sql = format!(
        "SELECT
            {label_select},
            COUNT(*)::BIGINT AS count,
            SUM(t.amount) AS amount,
            SUM(COALESCE(t.usd_value, CASE WHEN o.fiat = 'USD' THEN t.value ELSE NULL END)) AS usd
         FROM transfers t
         INNER JOIN quotes q ON t.quote = q.id
         INNER JOIN orders o ON q.order_id = o.id
         WHERE t.application_id = $1
           AND t.status = 'confirmed'
           AND t.observed >= $2
           AND t.observed < $3
         GROUP BY {label_group}"
    );
    let distribution_rows = DistributionRow::find_by_statement(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        distribution_sql,
        [application_id.into(), start.into(), end.into()],
    ))
    .all(&db)
    .await?;
    let mut distribution = BTreeMap::<String, Distribution>::new();
    for row in distribution_rows {
        let label = format_label(group, row.label_text, row.label_chain, row.label_address);
        distribution.insert(
            label,
            Distribution {
                count: row.count as u64,
                amount: row.amount,
                usd: row.usd,
            },
        );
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
    let series: Vec<_> = series
        .into_iter()
        .map(|(key, b)| {
            json!({
                "bucket": key,
                "orders": b.orders,
                "paid": b.paid,
                "volume": b.volume.to_plain_string(),
                "groups": b
                    .groups
                    .into_iter()
                    .map(|(k, v)| (k, v.to_plain_string()))
                    .collect::<BTreeMap<_, _>>(),
            })
        })
        .collect();
    let mut distribution: Vec<_> = distribution.into_iter().collect();
    distribution.sort_by(|a, b| b.1.usd.cmp(&a.1.usd));
    let distribution: Vec<_> = distribution
        .into_iter()
        .map(|(label, r)| {
            json!({
                "label": label,
                "transfers": r.count,
                "amount": (group == GroupBy::Asset).then(|| r.amount.to_plain_string()),
                "usd": r.usd.map(|v| v.to_plain_string()),
            })
        })
        .collect();
    Ok(json!({
        "current": current.snapshot(),
        "previous": previous.snapshot(),
        "review": review,
        "accumulating": accumulating,
        "failed_webhooks": failed_webhooks,
        "recent": recent,
        "series": series,
        "distribution": distribution,
        "networks": crate::blockchain::pool::status(app).await?,
        "pending": {
            "usd": pending.to_plain_string(),
            "addresses": addresses,
            "missing": missing,
            "priced_at": priced_at,
        },
    }))
}
