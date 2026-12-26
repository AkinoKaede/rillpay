use crate::{
    App,
    payments::address_limits,
    storage::{
        bytes::Address,
        entity::{orders, quotes, receivers, transfers},
    },
};
use anyhow::{Context, Result, ensure};
use bigdecimal::BigDecimal;
use chrono::{DateTime, FixedOffset, Utc};
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect,
    sea_query::{Expr, ExprTrait},
};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Issued deposit addresses, newest account first, then in the order they were added.
pub async fn list(app: &App, application_id: &str, d: &Value) -> Result<Value> {
    let db = &app.db;
    let search = d["search"].as_str().unwrap_or("").trim();
    ensure!(search.len() <= 128, "INVALID_INPUT");
    let (requested_page, page_size) =
        super::overview::resolve_page(d["page"].as_u64(), d["page_size"].as_u64())?;

    let deposits = || {
        receivers::Entity::find()
            .find_also_related(orders::Entity)
            .filter(orders::Column::ApplicationId.eq(application_id))
            .filter(orders::Column::Kind.eq("deposit"))
    };
    let mut count_query = receivers::Entity::find()
        .inner_join(orders::Entity)
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(orders::Column::Kind.eq("deposit"));
    let mut query = deposits();
    if let Ok(address) = search.parse::<Address>() {
        query = query.filter(receivers::Column::Address.eq(address));
        count_query = count_query.filter(receivers::Column::Address.eq(address));
    } else if !search.is_empty() {
        query = query.filter(super::overview::order_matches(search));
        count_query = count_query.filter(super::overview::order_matches(search));
    }
    let total = count_query.count(db).await?;
    let (page, pages, offset) = super::overview::clamp_page(requested_page, page_size, total);
    if let Some(cursor) = d["cursor"].as_str().filter(|s| !s.is_empty()) {
        let cursor = cursor.parse::<Address>().ok().context("INVALID_CURSOR")?;
        let (last, order) = deposits()
            .filter(receivers::Column::Address.eq(cursor))
            .one(db)
            .await?
            .context("INVALID_CURSOR")?;
        let order = order.context("INVALID_CURSOR")?;
        query = query.filter(
            Condition::any()
                .add(
                    Expr::tuple([
                        Expr::col((orders::Entity, orders::Column::Created)),
                        Expr::col((orders::Entity, orders::Column::Id)),
                    ])
                    .lt(Expr::tuple([
                        Expr::val(order.created),
                        Expr::val(order.id.clone()),
                    ])),
                )
                .add(
                    Condition::all()
                        .add(orders::Column::Id.eq(order.id))
                        .add(receivers::Column::Slot.gt(last.slot)),
                ),
        );
    } else if offset > 0 {
        query = query.offset(offset);
    }
    let mut rows = query
        .order_by_desc(orders::Column::Created)
        .order_by_desc(orders::Column::Id)
        .order_by_asc(receivers::Column::Slot)
        .limit(page_size as u64 + 1)
        .all(db)
        .await?;
    let more = rows.len() > page_size;
    rows.truncate(page_size);
    let next = rows.last().filter(|_| more).map(|(r, _)| r.address);
    let addresses: Vec<_> = rows.iter().map(|(r, _)| r.address).collect();

    let mut slots: HashMap<String, Vec<DateTime<FixedOffset>>> = HashMap::new();
    for (id, created) in receivers::Entity::find()
        .filter(receivers::Column::OrderId.is_in(rows.iter().map(|(r, _)| r.order_id.clone())))
        .filter(receivers::Column::Slot.gt(1))
        .select_only()
        .columns([receivers::Column::OrderId, receivers::Column::Created])
        .order_by_asc(receivers::Column::Slot)
        .into_tuple::<(String, DateTime<FixedOffset>)>()
        .all(db)
        .await?
    {
        slots.entry(id).or_default().push(created);
    }
    let mut assets: HashMap<Address, Vec<Value>> = HashMap::new();
    for quote in quotes::Entity::find()
        .filter(quotes::Column::Address.is_in(addresses.iter().copied()))
        .order_by_asc(quotes::Column::Issued)
        .order_by_asc(quotes::Column::Id)
        .all(db)
        .await?
    {
        assets.entry(quote.address).or_default().push(json!({
            "id":quote.id,"asset":quote.asset,
            "balance":quote.balance.normalized().to_plain_string(),
            "sweeping":quote.sweep_tx.is_some()
        }));
    }
    let received: HashMap<Address, (BigDecimal, DateTime<FixedOffset>)> = transfers::Entity::find()
        .inner_join(quotes::Entity)
        .filter(quotes::Column::Address.is_in(addresses))
        .filter(transfers::Column::Status.eq("confirmed"))
        .select_only()
        .column(quotes::Column::Address)
        .column_as(transfers::Column::Value.sum(), "received")
        .column_as(transfers::Column::Observed.max(), "last_received")
        .group_by(quotes::Column::Address)
        .into_tuple::<(Address, BigDecimal, DateTime<FixedOffset>)>()
        .all(db)
        .await?
        .into_iter()
        .map(|(address, value, time)| (address, (value, time)))
        .collect();

    let now = Utc::now();
    let mut result = Vec::with_capacity(rows.len());
    for (receiver, order) in rows {
        let order = order.context("NOT_FOUND")?;
        let total = received.get(&receiver.address);
        let extras: &[_] = slots.get(&order.id).map_or(&[][..], Vec::as_slice);
        let next = address_limits::available_at(extras).filter(|t| *t > now);
        result.push(json!({
            "address":receiver.address,"slot":receiver.slot,"slots":extras.len()+1,
            "address_limit":address_limits::maximum(&order.kind),"next_address_at":next,
            "order_id":order.id,"reference":order.reference,"fiat":order.fiat,
            "status":order.status,
            "received":total.map_or_else(|| "0".into(), |(v, _)| v.normalized().to_plain_string()),
            "last_received":total.map(|(_, time)| time),
            "assets":assets.remove(&receiver.address).unwrap_or_default()
        }));
    }
    Ok(json!({
        "addresses": result,
        "next": next,
        "pagination": super::overview::page_meta(page, page_size, total, pages),
    }))
}
