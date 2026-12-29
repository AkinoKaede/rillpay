use crate::{
    App, hosted,
    storage::bytes::{Address, Bytes32},
    storage::entity::{
        applications, assets, config, cursor_state, market, orders, quotes, rates as fixed,
        receiver_observations, rpc_networks, transfers,
    },
};
use anyhow::{Context, Result, bail, ensure};
use bigdecimal::BigDecimal;
use sea_orm::{
    AccessMode, ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, EntityTrait,
    IsolationLevel, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
    TransactionTrait,
    sea_query::{
        Alias, Expr, ExprTrait, Order as SeaOrder, Query as SeaQuery, UnionType,
        extension::postgres::PgExpr,
    },
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

fn contains_pattern(search: &str) -> String {
    let escaped = search
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

/// Default rows per page of orders or payments.
const PAGE: usize = 50;
/// Maximum rows per page accepted from a client.
const MAX_PAGE_SIZE: usize = 100;

pub(crate) fn resolve_page(page: Option<u64>, page_size: Option<u64>) -> Result<(u64, usize)> {
    let page = page.unwrap_or(1);
    ensure!(page >= 1, "INVALID_INPUT");
    let size = match page_size {
        Some(n) => {
            ensure!((1..=MAX_PAGE_SIZE as u64).contains(&n), "INVALID_INPUT");
            usize::try_from(n).map_err(|_| anyhow::anyhow!("INVALID_INPUT"))?
        }
        None => PAGE,
    };
    Ok((page, size))
}

pub(crate) fn clamp_page(requested: u64, page_size: usize, total: u64) -> (u64, u64, u64) {
    let pages = std::cmp::max(total.div_ceil(page_size as u64), 1);
    let page = std::cmp::min(requested, pages);
    let offset = page.saturating_sub(1).saturating_mul(page_size as u64);
    (page, pages, offset)
}

pub(crate) fn page_meta(page: u64, page_size: usize, total: u64, pages: u64) -> Value {
    json!({
        "page": page,
        "page_size": page_size,
        "total": total,
        "pages": pages,
    })
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Section {
    Workspace,
    Orders,
    Payments,
    Balances,
    Rates,
}

#[derive(Default, Deserialize)]
struct OverviewFilter {
    id: Option<String>,
    start: Option<String>,
    end: Option<String>,
    status: Option<String>,
}

#[derive(Default, Deserialize)]
struct OverviewRequest {
    #[serde(default)]
    sections: Option<Vec<Section>>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    filter: OverviewFilter,
    #[serde(default)]
    search: Option<String>,
    #[serde(default)]
    search_payments: bool,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    page: Option<u64>,
    #[serde(default)]
    page_size: Option<u64>,
    #[serde(default)]
    include_prices: bool,
}

struct ParsedFilters<'a> {
    kind: crate::types::OrderKind,
    search: &'a str,
    paging_payments: bool,
    cursor: Option<&'a str>,
    page: u64,
    page_size: usize,
    order_id: Option<crate::types::OrderId>,
    range: Option<(
        chrono::DateTime<chrono::FixedOffset>,
        chrono::DateTime<chrono::FixedOffset>,
    )>,
    status: Option<&'a str>,
}

struct ListPage {
    rows: Vec<Value>,
    next: Option<String>,
    pagination: Value,
    counts: Value,
}

impl OverviewRequest {
    fn parse_filters(&self) -> Result<ParsedFilters<'_>> {
        let search = self.search.as_deref().unwrap_or("").trim();
        ensure!(search.len() <= 128, "INVALID_INPUT");
        let (page, page_size) = resolve_page(self.page, self.page_size)?;
        let order_id = self
            .filter
            .id
            .as_deref()
            .map(crate::types::OrderId::parse)
            .transpose()?;
        let range = match (self.filter.start.as_deref(), self.filter.end.as_deref()) {
            (Some(start), Some(end)) => Some((
                chrono::DateTime::parse_from_rfc3339(start).context("INVALID_RANGE")?,
                chrono::DateTime::parse_from_rfc3339(end).context("INVALID_RANGE")?,
            )),
            _ => None,
        };
        let status = self.filter.status.as_deref();
        if let Some(status) = status {
            ensure!(
                matches!(
                    status,
                    "paid"
                        | "closed"
                        | "open"
                        | "expired"
                        | "accumulating"
                        | "review"
                        | "attention"
                        | "ignored"
                        | "confirmed"
                ),
                "INVALID_INPUT"
            );
        }
        Ok(ParsedFilters {
            kind: if self.kind.as_deref() == Some("deposit") {
                crate::types::OrderKind::Deposit
            } else {
                crate::types::OrderKind::Payment
            },
            search,
            paging_payments: self.search_payments,
            cursor: self.cursor.as_deref().filter(|s| !s.is_empty()),
            page,
            page_size,
            order_id,
            range,
            status,
        })
    }

    fn wants(&self, section: Section) -> bool {
        self.sections
            .as_ref()
            .is_none_or(|list| list.contains(&section))
    }
}

pub(super) fn order_matches(search: &str) -> Condition {
    let pattern = contains_pattern(search);
    Condition::any()
        .add(Expr::col((orders::Entity, orders::Column::Id)).ilike(pattern.clone()))
        .add(Expr::col((orders::Entity, orders::Column::Reference)).ilike(pattern))
}

pub async fn overview(
    app: &App,
    user: &crate::types::AuthUser,
    application_id: &str,
    d: &Value,
) -> Result<Value> {
    let req: OverviewRequest =
        serde_json::from_value(d.clone()).map_err(|_| anyhow::anyhow!("INVALID_INPUT"))?;
    let filters = req.parse_filters()?;
    let db = &app.db;
    let can_review = user.can("payments", "review");
    let mut out = Map::new();

    let want_workspace = req.wants(Section::Workspace);
    let want_orders =
        req.wants(Section::Orders) && (user.can("orders", "read") || user.can("deposits", "read"));
    let want_payments = req.wants(Section::Payments) && user.can("payments", "read");
    let want_balances = req.wants(Section::Balances) && user.can("sweeps", "read");
    let want_rates = req.wants(Section::Rates) && user.can("rates", "read");

    let mut loaded_config: Option<config::Model> = None;

    if want_workspace {
        let config = load_workspace(app, user, application_id, &mut out).await?;
        loaded_config = Some(config);
    } else {
        let exists = applications::Entity::find_by_id(application_id)
            .select_only()
            .column(applications::Column::Id)
            .into_tuple::<String>()
            .one(db)
            .await?
            .is_some();
        ensure!(exists, "NOT_FOUND");
    }

    let mut order_page = None;
    let mut payment_page = None;

    if want_orders {
        let result = load_orders(db, application_id, &filters).await?;
        out.insert("orders".into(), Value::Array(result.rows));
        order_page = Some((result.next, result.pagination, result.counts));
    }

    if want_payments {
        let result = load_payments(db, can_review, application_id, &filters).await?;
        out.insert("transfers".into(), Value::Array(result.rows));
        payment_page = Some((result.next, result.pagination, result.counts));
    }

    if want_orders || want_payments {
        let active = if want_payments && (!want_orders || filters.paging_payments) {
            payment_page.take()
        } else {
            order_page.take()
        };
        if let Some((next, pagination, counts)) = active {
            out.insert("next".into(), json!(next));
            out.insert("pagination".into(), pagination);
            out.insert("counts".into(), counts);
        }
    }

    if want_balances {
        out.insert(
            "balances".into(),
            Value::Array(load_balances(db, application_id).await?),
        );
    }

    if want_rates {
        let cfg = match loaded_config {
            Some(cfg) => cfg,
            None => config::Entity::find_by_id(true)
                .one(db)
                .await?
                .context("NO_CONFIG")?,
        };
        let (rates, market) = load_rates(app, &cfg, req.include_prices).await?;
        out.insert("config".into(), json!(cfg));
        out.insert("rates".into(), Value::Array(rates));
        out.insert("market".into(), Value::Array(market));
    }

    Ok(Value::Object(out))
}

async fn load_workspace(
    app: &App,
    user: &crate::types::AuthUser,
    application_id: &str,
    out: &mut Map<String, Value>,
) -> Result<config::Model> {
    let db = &app.db;
    let can_manage_apps = user.can("applications", "write");
    let mut query = applications::Entity::find();
    match &user.app_scope {
        crate::types::AppScope::All => {}
        crate::types::AppScope::Selected(ids) => {
            query = query.filter(applications::Column::Id.is_in(ids.iter().cloned()));
        }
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
                "id": entry.id,
                "name": entry.name,
                "enabled": entry.enabled,
                "deposit_currency": entry.deposit_currency,
                "deposit_precision": entry.deposit_precision,
                "deposit_convert": entry.deposit_convert,
                "keyed": entry.api_key.is_some(),
                "webhook": entry.webhook,
                "ip_allowlist": can_manage_apps.then_some(entry.ip_allowlist),
            })
        })
        .collect::<Vec<_>>();
    ensure!(
        applications.iter().any(|v| v["id"] == application_id),
        "NOT_FOUND"
    );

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
            v["connected"] = json!(hosted::connected(&a, Some(&app.networks)));
            v["preset"] = json!(crate::payments::receivers::is_preset(&a.id));
            v
        })
        .collect::<Vec<_>>();

    let config = config::Entity::find_by_id(true)
        .one(db)
        .await?
        .context("NO_CONFIG")?;

    let settings = rpc_networks::Entity::find()
        .order_by_asc(rpc_networks::Column::Chain)
        .all(db)
        .await?
        .into_iter()
        .filter(|row| app.networks.contains(row.chain))
        .map(|row| json!({"chain": row.chain, "display_name": row.display_name}))
        .collect::<Vec<_>>();

    let network = app.networks.shared()?;
    let chains = cursor_state::Entity::find()
        .filter(cursor_state::Column::Chain.ne(crate::networks::RETIRED_BLAST))
        .order_by_asc(cursor_state::Column::Chain)
        .all(db)
        .await?;

    out.insert("applications".into(), Value::Array(applications));
    out.insert("assets".into(), Value::Array(assets));
    out.insert("config".into(), json!(&config));
    out.insert("chains".into(), json!(chains));
    out.insert(
        "networks".into(),
        json!(app.networks.iter().map(|n| n.id).collect::<Vec<_>>()),
    );
    out.insert(
        "active_networks".into(),
        json!(
            app.networks
                .iter()
                .filter(|n| n.runtime.running())
                .map(|n| n.id)
                .collect::<Vec<_>>()
        ),
    );
    out.insert("network_settings".into(), Value::Array(settings));
    out.insert(
        "network".into(),
        json!({
            "deployer": network["deployer"],
            "factory": network["factory"],
            "registry": network["registry"],
        }),
    );

    Ok(config)
}

async fn load_orders(
    db: &DatabaseConnection,
    application_id: &str,
    filters: &ParsedFilters<'_>,
) -> Result<ListPage> {
    let mut base = orders::Entity::find()
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(orders::Column::Kind.eq(filters.kind.as_str()));

    if !filters.search.is_empty() && !filters.paging_payments {
        base = base.filter(order_matches(filters.search));
    }
    if let Some(id) = filters.order_id.as_ref() {
        base = base.filter(orders::Column::Id.eq(id.as_str()));
    }
    if let Some((start, end)) = filters.range {
        base = base
            .filter(orders::Column::Created.gte(start))
            .filter(orders::Column::Created.lt(end));
    }

    let snapshot = db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?;
    let now = chrono::Utc::now();

    let (total, counts) = if filters.kind == crate::types::OrderKind::Deposit {
        let all = base.clone().count(&snapshot).await?;
        let open = base
            .clone()
            .filter(orders::Column::Status.eq("open"))
            .filter(
                Condition::any()
                    .add(orders::Column::ExpiresAt.is_null())
                    .add(orders::Column::ExpiresAt.gt(now)),
            )
            .count(&snapshot)
            .await?;
        let accumulating = base
            .clone()
            .filter(Expr::col(orders::Column::Paid).gt(Expr::col(orders::Column::Credited)))
            .count(&snapshot)
            .await?;
        let closed = base
            .clone()
            .filter(orders::Column::Status.eq("closed"))
            .count(&snapshot)
            .await?;
        let total = match filters.status {
            Some("open") => open,
            Some("accumulating") => accumulating,
            Some("closed") => closed,
            _ => all,
        };
        (
            total,
            json!({
                "all": all,
                "open": open,
                "accumulating": accumulating,
                "closed": closed,
            }),
        )
    } else {
        let all = base.clone().count(&snapshot).await?;
        let open = base
            .clone()
            .filter(orders::Column::Status.eq("open"))
            .filter(
                Condition::any()
                    .add(orders::Column::ExpiresAt.is_null())
                    .add(orders::Column::ExpiresAt.gt(now)),
            )
            .count(&snapshot)
            .await?;
        let paid = base
            .clone()
            .filter(orders::Column::Status.eq("paid"))
            .count(&snapshot)
            .await?;
        let expired = base
            .clone()
            .filter(orders::Column::Status.eq("open"))
            .filter(orders::Column::ExpiresAt.lte(now))
            .count(&snapshot)
            .await?;
        let closed = base
            .clone()
            .filter(orders::Column::Status.eq("closed"))
            .count(&snapshot)
            .await?;
        let total = match filters.status {
            Some("open") => open,
            Some("paid") => paid,
            Some("expired") => expired,
            Some("closed") => closed,
            _ => all,
        };
        (
            total,
            json!({
                "all": all,
                "open": open,
                "paid": paid,
                "expired": expired,
                "closed": closed,
            }),
        )
    };

    let mut feed = base;
    match filters.status {
        Some(status @ ("paid" | "closed")) => {
            feed = feed.filter(orders::Column::Status.eq(status));
        }
        // An order stays open in storage after it expires, so split it here.
        Some("open") => {
            feed = feed.filter(orders::Column::Status.eq("open")).filter(
                Condition::any()
                    .add(orders::Column::ExpiresAt.is_null())
                    .add(orders::Column::ExpiresAt.gt(now)),
            );
        }
        Some("expired") => {
            feed = feed
                .filter(orders::Column::Status.eq("open"))
                .filter(orders::Column::ExpiresAt.lte(now));
        }
        Some("accumulating") => {
            feed = feed
                .filter(Expr::col(orders::Column::Paid).gt(Expr::col(orders::Column::Credited)));
        }
        Some("review" | "attention" | "ignored" | "confirmed") | None => {}
        Some(_) => bail!("INVALID_INPUT"),
    }

    let (page, pages, offset) = clamp_page(filters.page, filters.page_size, total);
    let active_cursor = filters.cursor.filter(|_| !filters.paging_payments);
    if let Some(cursor) = active_cursor {
        let last = orders::Entity::find_by_id(cursor)
            .filter(orders::Column::ApplicationId.eq(application_id))
            .one(&snapshot)
            .await?
            .context("INVALID_CURSOR")?;
        feed = feed.filter(
            Expr::tuple([
                Expr::col(orders::Column::Created),
                Expr::col(orders::Column::Id),
            ])
            .lt(Expr::tuple([Expr::val(last.created), Expr::val(last.id)])),
        );
    } else if offset > 0 {
        feed = feed.offset(offset);
    }

    let mut rows = feed
        .order_by_desc(orders::Column::Created)
        .order_by_desc(orders::Column::Id)
        .limit(filters.page_size as u64 + 1)
        .all(&snapshot)
        .await?;
    snapshot.commit().await?;

    let more_orders = rows.len() > filters.page_size;
    rows.truncate(filters.page_size);
    let next_order = rows
        .last()
        .filter(|_| more_orders)
        .map(|order| order.id.clone());
    let orders = rows
        .into_iter()
        .map(|order| {
            json!({
                "id": order.id,
                "reference": order.reference,
                "token": order.token,
                "kind": order.kind,
                "deposit_precision": order.deposit_precision,
                "fiat": order.fiat,
                "amount": order.amount.to_plain_string(),
                "paid": order.paid.normalized().to_plain_string(),
                "remaining": Ord::max(&order.amount - &order.paid, BigDecimal::from(0))
                    .normalized()
                    .to_plain_string(),
                "credited": order.credited.normalized().to_plain_string(),
                "status": order.status,
                "created": order.created,
                "expires_at": order.expires_at,
            })
        })
        .collect();
    Ok(ListPage {
        rows: orders,
        next: next_order,
        pagination: page_meta(page, filters.page_size, total, pages),
        counts,
    })
}

fn push_transfer_receipt(
    receipts: &mut Vec<(PaymentCursor, Value)>,
    owner: bool,
    transfer: transfers::Model,
    quote: Option<quotes::Model>,
) -> Result<()> {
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
            "chain": transfer.chain,
            "tx": transfer.tx,
            "idx": transfer.idx,
            "amount": transfer.amount.normalized().to_plain_string(),
            "value": transfer.value.normalized().to_plain_string(),
            "status": if transfer.status == "review" && transfer.resolution.is_some() {
                "ignored"
            } else {
                &transfer.status
            },
            "resolution": transfer.resolution.filter(|_| owner),
            "observed": transfer.observed,
            "asset": quote.asset,
            "order_id": quote.order_id,
            "address": quote.address,
        }),
    ));
    Ok(())
}

fn push_observation_receipt(
    receipts: &mut Vec<(PaymentCursor, Value)>,
    owner: bool,
    row: receiver_observations::Model,
) {
    receipts.push((
        PaymentCursor {
            observed: std::cmp::Reverse(row.observed.to_utc()),
            observation: true,
            chain: row.chain,
            tx: row.tx,
            idx: row.idx,
        },
        json!({
            "chain": row.chain,
            "tx": row.tx,
            "idx": row.idx,
            "observed": row.observed,
            "amount": row.amount.map(|n| n.normalized().to_plain_string()),
            "units": row.units.to_plain_string(),
            "value": null,
            "status": if row.resolution.is_some() { "ignored" } else { "review" },
            "resolution": row.resolution.filter(|_| owner),
            "asset": row.asset,
            "reason": row.reason,
            "contract": row.contract,
            "order_id": row.order_id,
            "address": row.address,
        }),
    ));
}

async fn load_payments(
    db: &DatabaseConnection,
    owner: bool,
    application_id: &str,
    filters: &ParsedFilters<'_>,
) -> Result<ListPage> {
    use receiver_observations::Column as Observation;
    let mut base_observations =
        receiver_observations::Entity::find().filter(Observation::ApplicationId.eq(application_id));
    let mut base_payments =
        transfers::Entity::find().filter(transfers::Column::ApplicationId.eq(application_id));

    if !filters.search.is_empty() && filters.paging_payments {
        if let Ok(tx) = filters.search.parse::<Bytes32>() {
            base_payments = base_payments.filter(transfers::Column::Tx.eq(tx));
            base_observations = base_observations.filter(Observation::Tx.eq(tx));
        } else if let Ok(address) = filters.search.parse::<Address>() {
            base_payments = base_payments.filter(quotes::Column::Address.eq(address));
            base_observations = base_observations.filter(Observation::Address.eq(address));
        } else {
            let pattern = contains_pattern(filters.search);
            base_payments = base_payments.filter(
                Expr::col((quotes::Entity, quotes::Column::OrderId)).ilike(pattern.clone()),
            );
            base_observations =
                base_observations.filter(Expr::col(Observation::OrderId).ilike(pattern));
        }
    }
    if let Some(id) = filters.order_id.as_ref() {
        base_payments = base_payments.filter(quotes::Column::OrderId.eq(id.as_str()));
        base_observations = base_observations.filter(Observation::OrderId.eq(id.as_str()));
    }
    if let Some((start, end)) = filters.range {
        base_observations = base_observations
            .filter(Observation::Observed.gte(start))
            .filter(Observation::Observed.lt(end));
        base_payments = base_payments
            .filter(transfers::Column::Observed.gte(start))
            .filter(transfers::Column::Observed.lt(end));
    }

    // Approval can move an observation into transfers between reads, so counts and rows
    // share one RepeatableRead snapshot.
    let snapshot = db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await?;

    let base_payments_joined = base_payments.clone().inner_join(quotes::Entity);
    let all_transfers = base_payments_joined.clone().count(&snapshot).await?;
    let confirmed_count = base_payments_joined
        .clone()
        .filter(transfers::Column::Status.eq("confirmed"))
        .count(&snapshot)
        .await?;
    let transfer_review_count = base_payments_joined
        .clone()
        .filter(transfers::Column::Status.eq("review"))
        .filter(transfers::Column::Resolution.is_null())
        .count(&snapshot)
        .await?;
    let transfer_ignored_count = base_payments_joined
        .clone()
        .filter(transfers::Column::Status.eq("review"))
        .filter(transfers::Column::Resolution.is_not_null())
        .count(&snapshot)
        .await?;
    let obs_review_count = base_observations
        .clone()
        .filter(Observation::Resolution.is_null())
        .count(&snapshot)
        .await?;
    let obs_attention_count = base_observations
        .clone()
        .filter(Observation::Resolution.is_null())
        .filter(Observation::Reason.is_not_in(super::dashboard::QUIET_REASONS))
        .count(&snapshot)
        .await?;
    let obs_ignored_count = base_observations
        .clone()
        .filter(Observation::Resolution.is_not_null())
        .count(&snapshot)
        .await?;
    let all_obs = obs_review_count + obs_ignored_count;

    let (transfer_total, obs_total) = match filters.status {
        Some("confirmed") => (confirmed_count, 0),
        Some("review") => (transfer_review_count, obs_review_count),
        Some("attention") => (transfer_review_count, obs_attention_count),
        Some("ignored") => (transfer_ignored_count, obs_ignored_count),
        _ => (all_transfers, all_obs),
    };
    let total = transfer_total + obs_total;
    let counts = json!({
        "all": all_transfers + all_obs,
        "confirmed": confirmed_count,
        "attention": transfer_review_count + obs_attention_count,
        "review": transfer_review_count + obs_review_count,
        "ignored": transfer_ignored_count + obs_ignored_count,
    });

    let mut payments = base_payments;
    let mut observations = base_observations;
    match filters.status {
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
        _ => {}
    }

    let (page, pages, offset) = clamp_page(filters.page, filters.page_size, total);
    let active_cursor = filters.cursor.filter(|_| filters.paging_payments);
    let mut receipts = Vec::new();
    let fetch_limit = filters.page_size as u64 + 1;

    if let Some(cursor) = active_cursor {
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
        let rows = payments
            .order_by_desc(transfers::Column::Observed)
            .order_by_asc(transfers::Column::Chain)
            .order_by_asc(transfers::Column::Tx)
            .order_by_asc(transfers::Column::Idx)
            .limit(fetch_limit)
            .find_also_related(quotes::Entity)
            .all(&snapshot)
            .await?;
        for (transfer, quote) in rows {
            push_transfer_receipt(&mut receipts, owner, transfer, quote)?;
        }
        if filters.status != Some("confirmed") {
            for row in observations
                .order_by_desc(Observation::Observed)
                .order_by_asc(Observation::Chain)
                .order_by_asc(Observation::Tx)
                .order_by_asc(Observation::Idx)
                .limit(fetch_limit)
                .all(&snapshot)
                .await?
            {
                push_observation_receipt(&mut receipts, owner, row);
            }
        }
    } else if total == 0 {
        // Nothing matches the active filters.
    } else if obs_total == 0 {
        let rows = payments
            .order_by_desc(transfers::Column::Observed)
            .order_by_asc(transfers::Column::Chain)
            .order_by_asc(transfers::Column::Tx)
            .order_by_asc(transfers::Column::Idx)
            .offset(offset)
            .limit(fetch_limit)
            .find_also_related(quotes::Entity)
            .all(&snapshot)
            .await?;
        for (transfer, quote) in rows {
            push_transfer_receipt(&mut receipts, owner, transfer, quote)?;
        }
    } else if transfer_total == 0 {
        for row in observations
            .order_by_desc(Observation::Observed)
            .order_by_asc(Observation::Chain)
            .order_by_asc(Observation::Tx)
            .order_by_asc(Observation::Idx)
            .offset(offset)
            .limit(fetch_limit)
            .all(&snapshot)
            .await?
        {
            push_observation_receipt(&mut receipts, owner, row);
        }
    } else if offset == 0 {
        let rows = payments
            .order_by_desc(transfers::Column::Observed)
            .order_by_asc(transfers::Column::Chain)
            .order_by_asc(transfers::Column::Tx)
            .order_by_asc(transfers::Column::Idx)
            .limit(fetch_limit)
            .find_also_related(quotes::Entity)
            .all(&snapshot)
            .await?;
        for (transfer, quote) in rows {
            push_transfer_receipt(&mut receipts, owner, transfer, quote)?;
        }
        for row in observations
            .order_by_desc(Observation::Observed)
            .order_by_asc(Observation::Chain)
            .order_by_asc(Observation::Tx)
            .order_by_asc(Observation::Idx)
            .limit(fetch_limit)
            .all(&snapshot)
            .await?
        {
            push_observation_receipt(&mut receipts, owner, row);
        }
    } else {
        // Offset across two independent tables via a compact key UNION ALL so page jumps stay O(limit).
        let mut transfer_keys_query = payments
            .inner_join(quotes::Entity)
            .select_only()
            .column_as(transfers::Column::Observed, "observed")
            .expr_as(Expr::val(0i32), "observation")
            .column_as(transfers::Column::Chain, "chain")
            .column_as(transfers::Column::Tx, "tx")
            .column_as(transfers::Column::Idx, "idx")
            .into_query();
        let obs_keys_query = observations
            .select_only()
            .column_as(Observation::Observed, "observed")
            .expr_as(Expr::val(1i32), "observation")
            .column_as(Observation::Chain, "chain")
            .column_as(Observation::Tx, "tx")
            .column_as(Observation::Idx, "idx")
            .into_query();
        transfer_keys_query.union(UnionType::All, obs_keys_query);
        let merged = SeaQuery::select()
            .columns([
                Alias::new("observation"),
                Alias::new("chain"),
                Alias::new("tx"),
                Alias::new("idx"),
            ])
            .from_subquery(transfer_keys_query, Alias::new("merged_payments"))
            .order_by(Alias::new("observed"), SeaOrder::Desc)
            .order_by(Alias::new("observation"), SeaOrder::Asc)
            .order_by(Alias::new("chain"), SeaOrder::Asc)
            .order_by(Alias::new("tx"), SeaOrder::Asc)
            .order_by(Alias::new("idx"), SeaOrder::Asc)
            .offset(offset)
            .limit(fetch_limit)
            .to_owned();
        let key_rows = snapshot.query_all(&merged).await?;
        let mut t_cond = Condition::any();
        let mut o_cond = Condition::any();
        let mut has_t = false;
        let mut has_o = false;
        for row in key_rows {
            let observation: i32 = row.try_get("", "observation")?;
            let chain: i32 = row.try_get("", "chain")?;
            let tx: Bytes32 = row.try_get("", "tx")?;
            let idx: i32 = row.try_get("", "idx")?;
            if observation == 0 {
                has_t = true;
                t_cond = t_cond.add(
                    Condition::all()
                        .add(transfers::Column::Chain.eq(chain))
                        .add(transfers::Column::Tx.eq(tx))
                        .add(transfers::Column::Idx.eq(idx)),
                );
            } else {
                has_o = true;
                o_cond = o_cond.add(
                    Condition::all()
                        .add(Observation::Chain.eq(chain))
                        .add(Observation::Tx.eq(tx))
                        .add(Observation::Idx.eq(idx)),
                );
            }
        }
        if has_t {
            for (transfer, quote) in transfers::Entity::find()
                .filter(t_cond)
                .find_also_related(quotes::Entity)
                .all(&snapshot)
                .await?
            {
                push_transfer_receipt(&mut receipts, owner, transfer, quote)?;
            }
        }
        if has_o {
            for row in receiver_observations::Entity::find()
                .filter(o_cond)
                .all(&snapshot)
                .await?
            {
                push_observation_receipt(&mut receipts, owner, row);
            }
        }
    }

    snapshot.commit().await?;
    receipts.sort_by_key(|(position, _)| *position);
    let more_payments = receipts.len() > filters.page_size;
    receipts.truncate(filters.page_size);
    let next = receipts
        .last()
        .filter(|_| more_payments)
        .map(|(position, _)| position.encode());
    let transfers = receipts.into_iter().map(|(_, row)| row).collect();
    Ok(ListPage {
        rows: transfers,
        next,
        pagination: page_meta(page, filters.page_size, total, pages),
        counts,
    })
}

async fn load_balances(db: &DatabaseConnection, application_id: &str) -> Result<Vec<Value>> {
    Ok(quotes::Entity::find()
        .inner_join(orders::Entity)
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(quotes::Column::Balance.gt(0))
        .filter(quotes::Column::SweepTx.is_null())
        .order_by_asc(quotes::Column::Asset)
        .order_by_desc(quotes::Column::Balance)
        .limit(100)
        .all(db)
        .await?
        .into_iter()
        .map(|q| {
            json!({
                "id": q.id,
                "asset": q.asset,
                "address": q.address,
                "balance": q.balance.normalized().to_plain_string(),
                "order_id": q.order_id,
                "sweep_retry_at": q.sweep_retry_at.filter(|at| *at > chrono::Utc::now()),
            })
        })
        .collect())
}

async fn load_rates(
    app: &App,
    config: &config::Model,
    include_prices: bool,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let rates = fixed::Entity::find()
        .filter(fixed::Column::Mode.eq(&config.mode))
        .order_by_asc(fixed::Column::Fiat)
        .order_by_asc(fixed::Column::Coin)
        .limit(500)
        .all(&app.db)
        .await?
        .into_iter()
        .map(|r| json!({"fiat": r.fiat, "coin": r.coin, "rate": r.rate.to_plain_string()}))
        .collect();
    let market = market_summary(app, config, include_prices).await?;
    Ok((rates, market))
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
            "fiat": fiat,
            "updated": updated,
            "stale": updated < cutoff,
            "prices": prices,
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

    #[test]
    fn overview_request_filters_sections_and_defaults_to_all() {
        let all: OverviewRequest = serde_json::from_value(json!({})).unwrap();
        assert!(all.wants(Section::Workspace));
        assert!(all.wants(Section::Orders));
        assert!(all.wants(Section::Payments));
        assert!(all.wants(Section::Balances));
        assert!(all.wants(Section::Rates));

        let partial: OverviewRequest =
            serde_json::from_value(json!({"sections": ["orders"]})).unwrap();
        assert!(partial.wants(Section::Orders));
        assert!(!partial.wants(Section::Workspace));
        assert!(!partial.wants(Section::Payments));
    }

    #[test]
    fn numbered_page_resolution_clamps_and_rejects_invalid_bounds() {
        assert_eq!(resolve_page(None, None).unwrap(), (1, PAGE));
        assert_eq!(resolve_page(Some(3), Some(25)).unwrap(), (3, 25));
        assert!(resolve_page(Some(0), None).is_err());
        assert!(resolve_page(Some(1), Some(0)).is_err());
        assert!(resolve_page(Some(1), Some(101)).is_err());

        assert_eq!(clamp_page(1, 50, 0), (1, 1, 0));
        assert_eq!(clamp_page(5, 50, 0), (1, 1, 0));
        assert_eq!(clamp_page(2, 50, 120), (2, 3, 50));
        assert_eq!(clamp_page(9, 50, 120), (3, 3, 100));
    }
}
