use crate::{
    App,
    shared::sleep_or_stop,
    storage::entity::{confirmation_policies as policies, cursor_state, rpc_metrics as metrics},
};
use anyhow::Result;
use chrono::{Timelike, Utc};
use sea_orm::{
    ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set,
    sea_query::{Expr, ExprTrait, OnConflict},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::Duration,
};
use tokio::sync::watch;

#[derive(Default)]
struct Counts {
    success: i64,
    failure: i64,
    ms: i64,
}

/// Per-instance RPC request counters flushed every 10 seconds to PostgreSQL.
#[derive(Default)]
pub struct RpcMetrics {
    counts: Mutex<BTreeMap<i32, Counts>>,
}

impl RpcMetrics {
    pub fn record(&self, chain: i32, ok: bool, elapsed: Duration) {
        let mut map = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let count = map.entry(chain).or_default();
        count.success += i64::from(ok);
        count.failure += i64::from(!ok);
        count.ms += elapsed.as_millis() as i64;
    }

    fn take(&self) -> BTreeMap<i32, Counts> {
        let mut map = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *map)
    }
}

pub fn record(app: &App, chain: i32, ok: bool, elapsed: Duration) {
    app.rpc_metrics.record(chain, ok, elapsed);
}

async fn flush(app: &App) {
    use metrics::Column as M;
    let counts = app.rpc_metrics.take();
    if counts.is_empty() {
        return;
    }
    let minute = Utc::now()
        .fixed_offset()
        .with_second(0)
        .and_then(|time| time.with_nanosecond(0))
        .expect("zero is a valid second and nanosecond");
    let rows = counts.into_iter().map(|(chain, c)| metrics::ActiveModel {
        chain: Set(chain),
        minute: Set(minute),
        success: Set(c.success),
        failure: Set(c.failure),
        duration_ms: Set(c.ms),
    });
    let mut conflict = OnConflict::columns([M::Chain, M::Minute]);
    for column in [M::Success, M::Failure, M::DurationMs] {
        conflict.value(
            column,
            Expr::col((metrics::Entity, column)).add(Expr::col(("excluded", column))),
        );
    }
    if metrics::Entity::insert_many(rows)
        .on_conflict(conflict)
        .exec_without_returning(&app.db)
        .await
        .is_err()
    {
        tracing::warn!("RPC metric flush failed");
    }
}

pub async fn worker(app: App, mut stop: watch::Receiver<bool>) {
    loop {
        let stopping = sleep_or_stop(Duration::from_secs(10), &mut stop).await;
        flush(&app).await;
        if stopping {
            break;
        }
    }
}

pub async fn status(app: &App) -> Result<Vec<Value>> {
    let mut stats = BTreeMap::<i32, Counts>::new();
    let since = Utc::now() - chrono::Duration::minutes(5);
    for m in metrics::Entity::find()
        .filter(metrics::Column::Minute.gt(since))
        .all(&app.db)
        .await?
    {
        let counts = stats.entry(m.chain).or_default();
        counts.success += m.success;
        counts.failure += m.failure;
        counts.ms += m.duration_ms;
    }
    let mut heights = policies::Entity::find()
        .select_only()
        .columns([policies::Column::Chain, policies::Column::Seen])
        .filter(policies::Column::SeenHash.is_not_null())
        .into_tuple::<(i32, i64)>()
        .all(&app.db)
        .await?
        .into_iter()
        .collect::<BTreeMap<_, _>>();
    let mut settled = BTreeMap::new();
    for cursor in cursor_state::Entity::find().all(&app.db).await? {
        settled.insert(cursor.chain, cursor.height);
        heights
            .entry(cursor.chain)
            .and_modify(|height| *height = std::cmp::max(*height, cursor.height))
            .or_insert(cursor.height);
    }
    let keys = app
        .networks
        .iter()
        .map(|net| format!("chain:head:{}", net.id))
        .collect::<Vec<_>>();
    let heads: Vec<Option<String>> = redis::cmd("MGET")
        .arg(&keys)
        .query_async(&mut app.cache.clone())
        .await
        .unwrap_or_default();
    let mut result = Vec::new();
    for (index, net) in app.networks.iter().enumerate() {
        if !net.runtime.running() {
            continue;
        }
        let counts = stats.remove(&net.id).unwrap_or_default();
        let sample = heads
            .get(index)
            .and_then(Option::as_deref)
            .and_then(|value| serde_json::from_str::<Value>(value).ok())
            .unwrap_or_default();
        let height = heights.get(&net.id);
        let stale = sample["updated"]
            .as_str()
            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
            .is_some_and(|at| at < Utc::now() - chrono::Duration::seconds(20));
        result.push(json!({
            "chain":net.id,"updated":sample["updated"],"head":sample["height"],"height":height,
            "stale":stale,"settled":settled.get(&net.id),
            "success":counts.success,"failure":counts.failure,
            "latency":counts.ms.checked_div(counts.success+counts.failure)
        }));
    }
    Ok(result)
}
