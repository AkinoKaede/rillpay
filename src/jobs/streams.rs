use crate::{
    App,
    storage::{entity::jobs, from_now},
};
use anyhow::Result;
use redis::{
    aio::ConnectionManager,
    streams::{StreamAutoClaimReply, StreamId, StreamReadReply},
};
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, QueryFilter, QueryOrder, QuerySelect, TransactionTrait,
    sea_query::{Expr, ExprTrait, LockBehavior, LockType},
};
use std::time::Duration;

const GROUP: &str = "workers";

pub async fn publish(app: &App) -> Result<()> {
    // A lost publish is repaired by the due scan. No Redis call holds a database lock.
    use jobs::Column as J;
    let tx = app.db.begin().await?;
    let rows = jobs::Entity::find()
        .select_only()
        .columns([J::Id, J::Consumer])
        .filter(super::ready())
        .filter(
            Condition::any()
                .add(J::PublishedAt.is_null())
                .add(Expr::col(J::PublishedAt).lt(from_now(-30))),
        )
        .order_by_asc(J::Due)
        .order_by_asc(J::Id)
        .limit(128)
        .lock_with_behavior(LockType::Update, LockBehavior::SkipLocked)
        .into_tuple::<(i64, String)>()
        .all(&tx)
        .await?;
    if !rows.is_empty() {
        jobs::Entity::update_many()
            .filter(J::Id.is_in(rows.iter().map(|row| row.0)))
            .col_expr(J::PublishedAt, Expr::current_timestamp())
            .exec(&tx)
            .await?;
    }
    tx.commit().await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut pipe = redis::pipe();
    for (id, consumer) in rows {
        pipe.cmd("XADD")
            .arg(format!("rillpay:jobs:{consumer}"))
            .arg("MAXLEN")
            .arg("~")
            .arg(10000)
            .arg("*")
            .arg("id")
            .arg(id)
            .ignore();
    }
    tokio::time::timeout(
        Duration::from_secs(1),
        pipe.query_async::<()>(&mut app.queue.clone()),
    )
    .await??;
    Ok(())
}

pub struct Inbox {
    redis: ConnectionManager,
    key: String,
    member: String,
    initialized: bool,
}

impl Inbox {
    pub fn new(app: &App, consumer: &str) -> Self {
        Self {
            redis: app.queue.clone(),
            key: format!("rillpay:jobs:{consumer}"),
            member: uuid::Uuid::now_v7().to_string(),
            initialized: false,
        }
    }

    pub async fn receive(&mut self, reclaim: bool) -> Result<Option<StreamId>> {
        if !self.initialized {
            let result = redis::cmd("XGROUP")
                .arg("CREATE")
                .arg(&self.key)
                .arg(GROUP)
                .arg("0")
                .arg("MKSTREAM")
                .query_async::<()>(&mut self.redis)
                .await;
            if let Err(err) = result
                && err.code() != Some("BUSYGROUP")
            {
                return Err(err.into());
            }
            self.initialized = true;
        }
        if reclaim {
            let pending: StreamAutoClaimReply = redis::cmd("XAUTOCLAIM")
                .arg(&self.key)
                .arg(GROUP)
                .arg(&self.member)
                .arg(90000)
                .arg("0-0")
                .arg("COUNT")
                .arg(1)
                .query_async(&mut self.redis)
                .await?;
            if let Some(entry) = pending.claimed.into_iter().next() {
                return Ok(Some(entry));
            }
        }
        let result = redis::cmd("XREADGROUP")
            .arg("GROUP")
            .arg(GROUP)
            .arg(&self.member)
            .arg("COUNT")
            .arg(1)
            .arg("STREAMS")
            .arg(&self.key)
            .arg(">")
            .query_async::<Option<StreamReadReply>>(&mut self.redis)
            .await;
        if result.is_err() {
            self.initialized = false;
        }
        Ok(result?.and_then(|reply| reply.keys.into_iter().flat_map(|key| key.ids).next()))
    }

    pub async fn ack(&mut self, entry: StreamId) -> Result<()> {
        redis::cmd("XACK")
            .arg(&self.key)
            .arg(GROUP)
            .arg(entry.id)
            .query_async::<i64>(&mut self.redis)
            .await?;
        Ok(())
    }
}
