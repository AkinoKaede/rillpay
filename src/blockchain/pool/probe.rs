use super::transport;
use crate::{App, shared::sleep_or_stop, storage::entity::rpc_metrics as metrics};
use chrono::Utc;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use std::time::Duration;
use tokio::sync::watch;

pub async fn worker(app: App, mut stop: watch::Receiver<bool>) {
    let mut round = 0u64;
    while !*stop.borrow() {
        if let Err(e) = transport::check_due(&app).await {
            tracing::warn!(%e, "RPC checks delayed");
        }
        if round.is_multiple_of(30) {
            let _ = metrics::Entity::delete_many()
                .filter(metrics::Column::Minute.lt(Utc::now() - chrono::Duration::days(1)))
                .exec(&app.db)
                .await;
        }
        round += 1;
        if sleep_or_stop(Duration::from_secs(2), &mut stop).await {
            break;
        }
    }
}
