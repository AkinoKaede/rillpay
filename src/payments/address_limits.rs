use crate::{
    limits::Limited,
    storage::{
        bytes::{Address, Bytes32},
        entity::receivers,
    },
};
use anyhow::{Result, ensure};
use chrono::{DateTime, Duration, FixedOffset, Utc};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, FromQueryResult, QueryFilter, QueryOrder,
    QuerySelect,
};

pub fn maximum(kind: &str) -> i32 {
    if kind == "deposit" { 10 } else { 3 }
}

// The default address is free. A payment has only two extra slots in its
// lifetime, so only deposit accounts can hit the rolling daily limit.
pub fn available_at(extras: &[DateTime<FixedOffset>]) -> Option<DateTime<FixedOffset>> {
    let cooldown = *extras.last()? + Duration::minutes(10);
    let daily = extras
        .iter()
        .rev()
        .nth(2)
        .map(|time| *time + Duration::hours(24));
    Some(daily.map_or(cooldown, |until| until.max(cooldown)))
}

#[derive(FromQueryResult, Clone)]
pub struct Slot {
    pub address: Address,
    pub salt: Bytes32,
    pub slot: i32,
    pub created: DateTime<FixedOffset>,
}

pub async fn slots(db: &impl ConnectionTrait, order: &str) -> Result<Vec<Slot>> {
    Ok(receivers::Entity::find()
        .filter(receivers::Column::OrderId.eq(order))
        .order_by_asc(receivers::Column::Slot)
        .select_only()
        .columns([
            receivers::Column::Address,
            receivers::Column::Salt,
            receivers::Column::Slot,
            receivers::Column::Created,
        ])
        .into_model::<Slot>()
        .all(db)
        .await?)
}

pub fn next_time(rows: &[Slot]) -> Option<DateTime<FixedOffset>> {
    let extras: Vec<_> = rows
        .iter()
        .filter(|r| r.slot > 1)
        .map(|r| r.created)
        .collect();
    available_at(&extras)
}

pub fn resolve(rows: &[Slot], kind: &str, slot: i32) -> Result<Option<Slot>> {
    ensure!((1..=maximum(kind)).contains(&slot), "ADDRESS_LIMIT");
    if let Some(row) = rows.iter().find(|row| row.slot == slot) {
        return Ok(Some(row.clone()));
    }
    ensure!(
        slot == rows.last().map_or(1, |r| r.slot + 1),
        "INVALID_SLOT"
    );
    if let Some(until) = next_time(rows) {
        let wait = until - Utc::now().fixed_offset();
        if wait > Duration::zero() {
            return Err(Limited::addresses(wait.as_seconds_f64().ceil() as u64).into());
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_extras_count_and_the_later_deadline_wins() {
        let first = Utc::now().fixed_offset();
        assert_eq!(available_at(&[]), None);
        assert_eq!(available_at(&[first]), Some(first + Duration::minutes(10)));
        let second = first + Duration::minutes(10);
        let day = first + Duration::hours(24);
        assert_eq!(
            available_at(&[first, second, second + Duration::minutes(10)]),
            Some(day)
        );
        assert_eq!(
            available_at(&[first, second, day]),
            Some(day + Duration::minutes(10))
        );
        assert_eq!(
            available_at(&[first, second, second + Duration::minutes(10), day]),
            Some(second + Duration::hours(24))
        );
    }
}
