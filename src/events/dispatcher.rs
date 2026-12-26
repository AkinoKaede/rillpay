use crate::{
    App,
    jobs::{self, streams},
    storage::entity::{config, domain_events, event_outbox},
    webhooks,
};
use anyhow::Result;
use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect, SelectExt,
    TransactionTrait,
    sea_query::{LockBehavior, LockType},
};
use std::{collections::HashMap, time::Duration};
use uuid::Uuid;

const BATCH: usize = 64;

// Consume a pending fact only when every durable consumer has a task.
pub async fn dispatch(db: &DatabaseConnection) -> Result<bool> {
    let tx = db.begin().await?;
    let pending = event_outbox::Entity::find()
        .order_by_asc(event_outbox::Column::EventId)
        .limit(BATCH as u64)
        .lock_with_behavior(LockType::Update, LockBehavior::SkipLocked)
        .all(&tx)
        .await?;
    if pending.is_empty() {
        tx.commit().await?;
        return Ok(false);
    }
    let ids: Vec<Uuid> = pending.iter().map(|row| row.event_id).collect();
    let mut events: HashMap<Uuid, domain_events::Model> = domain_events::Entity::find()
        .filter(domain_events::Column::Id.is_in(ids.iter().copied()))
        .all(&tx)
        .await?
        .into_iter()
        .map(|event| (event.id, event))
        .collect();
    let auto_sweep = config::Entity::find_by_id(true)
        .filter(config::Column::AutoSweep.eq(true))
        .exists(&tx)
        .await?;
    for row in &pending {
        // The outbox row references its event, so the event always exists.
        let Some(event) = events.remove(&row.event_id) else {
            continue;
        };
        if auto_sweep
            && matches!(
                event.kind.as_str(),
                "balance.changed" | "sweeps.settings_changed" | "rate.updated"
            )
        {
            jobs::enqueue(&tx, "sweeps", Some(event.id), "*").await?;
        }
        if let (Some(application_id), Some(endpoint)) = (&event.application_id, &row.endpoint) {
            webhooks::enqueue(&tx, event.id, application_id, endpoint, event.payload).await?;
        }
    }
    event_outbox::Entity::delete_many()
        .filter(event_outbox::Column::EventId.is_in(ids))
        .exec(&tx)
        .await?;
    tx.commit().await?;
    Ok(pending.len() == BATCH)
}

pub async fn run(app: App, mut stop: tokio::sync::watch::Receiver<bool>) {
    while !*stop.borrow() {
        let busy = dispatch(&app.db).await.unwrap_or_else(|err| {
            tracing::error!(%err, "Event dispatch delayed");
            false
        });
        if let Err(err) = streams::publish(&app).await {
            tracing::warn!(%err, "Queue wake-up delayed");
        }
        if !busy && crate::shared::sleep_or_stop(Duration::from_millis(300), &mut stop).await {
            break;
        }
    }
}
