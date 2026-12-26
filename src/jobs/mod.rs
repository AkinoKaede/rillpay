pub mod streams;
use crate::{
    App, pricing,
    storage::{
        entity::{config, jobs},
        from_now,
    },
    sweeps, webhooks,
};
use anyhow::{Context, Result};
use jobs::Column as J;
use sea_orm::{
    ActiveValue::Set,
    ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect, TransactionTrait,
    prelude::DateTimeWithTimeZone,
    sea_query::{Expr, ExprTrait, Func, LockBehavior, LockType, OnConflict},
};
use std::time::Duration;
use tokio::time::{Instant, timeout};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum Consumer {
    Webhooks,
    Sweeps(u32),
    Pricing,
}
impl Consumer {
    fn name(self) -> &'static str {
        match self {
            Self::Webhooks => "webhooks",
            Self::Sweeps(_) => "sweeps",
            Self::Pricing => "pricing",
        }
    }
}

pub struct Job {
    pub id: i64,
    pub key: String,
    pub version: i64,
    attempts: i32,
}

/// Jobs whose due time has passed and that no worker holds.
fn ready() -> Condition {
    Condition::all()
        .add(J::State.is_in(["pending", "retry"]))
        .add(Expr::col(J::Due).lte(Expr::current_timestamp()))
}

/// Queue one task. The partial unique indexes merge it with an equal outstanding task.
pub async fn enqueue(
    db: &impl ConnectionTrait,
    consumer: &str,
    event: Option<Uuid>,
    key: &str,
) -> Result<()> {
    jobs::Entity::insert(jobs::ActiveModel {
        consumer: Set(consumer.into()),
        event_id: Set(event),
        task_key: Set(key.into()),
        ..Default::default()
    })
    .on_conflict(OnConflict::new().do_nothing().to_owned())
    .exec_without_returning(db)
    .await?;
    Ok(())
}

pub async fn claim(
    db: &DatabaseConnection,
    consumer: Consumer,
    hint: Option<i64>,
) -> Result<Option<Job>> {
    let tx = db.begin().await?;
    let mut query = jobs::Entity::find()
        .filter(J::Consumer.eq(consumer.name()))
        .filter(
            Condition::any().add(ready()).add(
                Condition::all()
                    .add(J::State.eq("running"))
                    .add(Expr::col(J::LeaseUntil).lte(Expr::current_timestamp())),
            ),
        );
    if let Some(id) = hint {
        query = query.filter(J::Id.eq(id));
    }
    // The row lock is held until commit, so the update below cannot race another worker.
    let Some(found) = query
        .order_by_asc(J::Due)
        .order_by_asc(J::Id)
        .lock_with_behavior(LockType::Update, LockBehavior::SkipLocked)
        .one(&tx)
        .await?
    else {
        tx.commit().await?;
        return Ok(None);
    };
    let job = Job {
        id: found.id,
        key: found.task_key,
        version: found.lease_version + 1,
        attempts: found.attempts,
    };
    jobs::Entity::update_many()
        .filter(J::Id.eq(job.id))
        .col_expr(J::State, Expr::val("running"))
        .col_expr(J::LeaseUntil, from_now(60))
        .col_expr(J::LeaseVersion, Expr::val(job.version))
        .exec(&tx)
        .await?;
    if matches!(consumer, Consumer::Webhooks) {
        webhooks::expire_previous_attempt(&tx, &job).await?;
    }
    tx.commit().await?;
    Ok(Some(job))
}

#[derive(Debug)]
pub enum ResultState {
    Success(Option<i32>),
    Failure(&'static str, Option<i32>),
    Paused,
}

pub async fn finish(
    db: &DatabaseConnection,
    consumer: Consumer,
    job: &Job,
    result: ResultState,
) -> Result<()> {
    let (state, code, error, delay, increment) = match result {
        ResultState::Success(code) => ("succeeded", code, None, 0, 1),
        ResultState::Paused => ("retry", None, Some("ENDPOINT_DISABLED"), 60, 0),
        ResultState::Failure(error, code) if job.attempts >= 11 => {
            ("dead", code, Some(error), 0, 1)
        }
        ResultState::Failure(error, code) => {
            ("retry", code, Some(error), 30_i64 << job.attempts, 1)
        }
    };
    let tx = db.begin().await?;
    let updated = jobs::Entity::update_many()
        .filter(J::Id.eq(job.id))
        .filter(J::LeaseVersion.eq(job.version))
        .filter(J::State.eq("running"))
        .filter(Expr::col(J::LeaseUntil).gt(Expr::current_timestamp()))
        .col_expr(J::State, Expr::val(state))
        .col_expr(J::LastError, Expr::val(error))
        .col_expr(J::Due, from_now(delay))
        .col_expr(J::PublishedAt, Expr::val(None::<DateTimeWithTimeZone>))
        .col_expr(J::LeaseUntil, Expr::val(None::<DateTimeWithTimeZone>))
        .col_expr(J::Attempts, Expr::col(J::Attempts).add(increment))
        .exec(&tx)
        .await?;
    if updated.rows_affected != 1 {
        tracing::warn!(
            job = job.id,
            version = job.version,
            "Discarding expired worker result"
        );
        return Ok(());
    }
    if matches!(consumer, Consumer::Webhooks) {
        webhooks::complete(&tx, job, code, error).await?;
    }
    tx.commit().await?;
    metrics::counter!("rillpay_jobs_total","consumer"=>consumer.name(),"state"=>state).increment(1);
    Ok(())
}

async fn execute(app: &App, consumer: Consumer, job: &Job) -> Result<ResultState> {
    match consumer {
        Consumer::Webhooks => return webhooks::deliver(app, job).await,
        Consumer::Sweeps(wait) => sweeps::automatic(app, wait).await?,
        Consumer::Pricing => {
            let config = config::Entity::find_by_id(true)
                .one(&app.db)
                .await?
                .context("NO_CONFIG")?;
            if config.mode == "auto" {
                pricing::refresh(app, &job.key, config.ttl).await?;
            }
        }
    }
    Ok(ResultState::Success(None))
}

type Backlog = (String, i64, i64, Option<DateTimeWithTimeZone>);

async fn backlog(db: &DatabaseConnection) -> Result<Vec<Backlog>> {
    let id = || Expr::col(J::Id);
    Ok(jobs::Entity::find()
        .select_only()
        .column(J::Consumer)
        .column_as(
            Expr::from(Func::count(id()).filter(J::State.eq("dead"))),
            "dead",
        )
        .column_as(Expr::from(Func::count(id()).filter(ready())), "ready")
        .column_as(
            Expr::from(Func::min(Expr::col(J::Due)).filter(ready())),
            "oldest",
        )
        .filter(J::State.ne("succeeded"))
        .group_by(J::Consumer)
        .into_tuple()
        .all(db)
        .await?)
}

pub async fn observe(db: DatabaseConnection, mut stop: tokio::sync::watch::Receiver<bool>) {
    while !*stop.borrow() {
        match backlog(&db).await {
            Ok(rows) => {
                // Consumers without outstanding jobs report zero instead of a stale value.
                for consumer in ["pricing", "sweeps", "webhooks"] {
                    let (dead, ready, oldest) = rows
                        .iter()
                        .find(|row| row.0 == consumer)
                        .map_or((0, 0, None), |row| (row.1, row.2, row.3));
                    let age = oldest.map_or(0, |due| {
                        Ord::max((chrono::Utc::now() - due.to_utc()).num_milliseconds(), 0)
                    });
                    metrics::gauge!("rillpay_jobs_ready","consumer"=>consumer).set(ready as f64);
                    metrics::gauge!("rillpay_jobs_dead","consumer"=>consumer).set(dead as f64);
                    metrics::gauge!("rillpay_oldest_job_seconds","consumer"=>consumer)
                        .set(age as f64 / 1000.0);
                }
            }
            Err(err) => tracing::warn!(%err, "Job metrics delayed"),
        }
        if crate::shared::sleep_or_stop(Duration::from_secs(10), &mut stop).await {
            break;
        }
    }
}

pub async fn worker(
    app: App,
    consumer: Consumer,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut inbox = streams::Inbox::new(&app, consumer.name());
    let mut fallback = Instant::now();
    let mut reclaim = Instant::now();
    while !*shutdown.borrow() {
        let scan = Instant::now() >= fallback;
        let recover = Instant::now() >= reclaim && !scan;
        if recover {
            reclaim = Instant::now() + Duration::from_secs(30);
        }
        let entry = if scan {
            None
        } else {
            match timeout(Duration::from_secs(1), inbox.receive(recover)).await {
                Ok(Ok(entry)) => entry,
                _ => {
                    metrics::counter!("rillpay_queue_errors_total").increment(1);
                    None
                }
            }
        };
        let hint = entry.as_ref().and_then(|entry| entry.get::<i64>("id"));
        if scan {
            fallback = Instant::now() + Duration::from_secs(3);
        }
        if scan || hint.is_some() {
            match claim(&app.db, consumer, hint).await {
                Ok(Some(job)) => {
                    let outcome =
                        match timeout(Duration::from_secs(50), execute(&app, consumer, &job)).await
                        {
                            Ok(Ok(result)) => result,
                            Ok(Err(err)) => {
                                tracing::warn!(job=job.id,%err,"Job failed");
                                ResultState::Failure("EXECUTION_FAILED", None)
                            }
                            Err(_) => ResultState::Failure("TIMEOUT", None),
                        };
                    if let Err(err) = finish(&app.db, consumer, &job, outcome).await {
                        tracing::warn!(%err,"Job completion delayed");
                        continue;
                    }
                    if scan {
                        fallback = Instant::now();
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(%err,"Job claim delayed");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            }
        }
        if let Some(entry) = entry {
            if let Err(err) = inbox.ack(entry).await {
                tracing::warn!(%err,"Queue ACK delayed");
            }
        } else if Instant::now() < fallback {
            tokio::select! {
                _=shutdown.changed()=>break,
                ()=tokio::time::sleep(Duration::from_millis(250))=>{}
            }
        }
    }
}
