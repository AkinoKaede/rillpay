use crate::{
    App, id,
    jobs::{self, Job, ResultState},
    storage::entity::{applications, jobs as queue, outbox, webhook_attempts as attempts},
};
use anyhow::{Context, Result, ensure};
use sea_orm::{
    ActiveValue::Set,
    ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, EntityTrait,
    QueryFilter, QueryOrder, QuerySelect, SelectExt, TransactionTrait,
    prelude::DateTimeWithTimeZone,
    sea_query::{Expr, ExprTrait, Func, OnConflict},
};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

pub async fn enqueue(
    db: &DatabaseTransaction,
    event: Uuid,
    application_id: &str,
    endpoint: &str,
    body: Value,
) -> Result<()> {
    let delivery = id("evt");
    // Freeze the signed bytes so every retry and redelivery sends the same body.
    let raw = serde_json::to_vec(&body)?;
    let inserted = outbox::Entity::insert(outbox::ActiveModel {
        id: Set(delivery.clone()),
        application_id: Set(application_id.into()),
        event_id: Set(event),
        endpoint: Set(endpoint.into()),
        body: Set(body),
        raw_body: Set(raw),
        ..Default::default()
    })
    .on_conflict(
        OnConflict::column(outbox::Column::EventId)
            .do_nothing()
            .to_owned(),
    )
    .exec_without_returning(db)
    .await?;
    if inserted == 1 {
        jobs::enqueue(db, "webhooks", Some(event), &delivery).await?;
    }
    Ok(())
}

pub async fn expire_previous_attempt(db: &DatabaseTransaction, job: &Job) -> Result<()> {
    use attempts::Column as A;
    attempts::Entity::update_many()
        .filter(A::Delivery.eq(&job.key))
        .filter(A::FinishedAt.is_null())
        .col_expr(A::FinishedAt, Expr::current_timestamp())
        .col_expr(A::Error, Expr::val("LEASE_EXPIRED"))
        .exec(db)
        .await?;
    Ok(())
}

// Record the attempt only while this worker still owns the lease.
async fn start_attempt(db: &DatabaseConnection, job: &Job) -> Result<()> {
    use queue::Column as J;
    let tx = db.begin().await?;
    let owned = queue::Entity::find_by_id(job.id)
        .filter(J::State.eq("running"))
        .filter(J::LeaseVersion.eq(job.version))
        .filter(Expr::col(J::LeaseUntil).gt(Expr::current_timestamp()))
        .lock_shared()
        .one(&tx)
        .await?;
    ensure!(owned.is_some(), "EXPIRED_LEASE");
    attempts::Entity::insert(attempts::ActiveModel {
        delivery: Set(job.key.clone()),
        lease_version: Set(job.version),
        ..Default::default()
    })
    .exec_without_returning(&tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn deliver(app: &App, job: &Job) -> Result<ResultState> {
    let Some((delivery, Some(application))) = outbox::Entity::find_by_id(&job.key)
        .find_also_related(applications::Entity)
        .one(&app.db)
        .await?
    else {
        return Ok(ResultState::Paused);
    };
    let (Some(endpoint), Some(secret)) = (application.webhook, application.hook_key) else {
        return Ok(ResultState::Paused);
    };
    // A delivery stays bound to the endpoint that was configured when it was queued.
    if delivery.endpoint != endpoint {
        return Ok(ResultState::Paused);
    }
    let bytes = delivery.raw_body;
    start_attempt(&app.db, job).await?;
    let timestamp = chrono::Utc::now().timestamp();
    let signature = standardwebhooks::Webhook::new(&secret)?.sign(&job.key, timestamp, &bytes)?;
    let response = app
        .http
        .post(endpoint)
        .header("content-type", "application/json")
        .header("webhook-version", "1")
        .header("webhook-id", &job.key)
        .header("webhook-timestamp", timestamp)
        .header("webhook-signature", signature)
        .body(bytes)
        .send()
        .await;
    Ok(match response {
        Ok(res) if res.status().is_success() => {
            ResultState::Success(Some(res.status().as_u16().into()))
        }
        Ok(res) => ResultState::Failure("HTTP_ERROR", Some(res.status().as_u16().into())),
        Err(err) if err.is_timeout() => ResultState::Failure("TIMEOUT", None),
        Err(_) => ResultState::Failure("NETWORK_ERROR", None),
    })
}

pub async fn complete(
    db: &DatabaseTransaction,
    job: &Job,
    code: Option<i32>,
    error: Option<&str>,
) -> Result<()> {
    use attempts::Column as A;
    use outbox::Column as O;
    attempts::Entity::update_many()
        .filter(A::Delivery.eq(&job.key))
        .filter(A::LeaseVersion.eq(job.version))
        .col_expr(A::FinishedAt, Func::cust("clock_timestamp").into())
        .col_expr(A::HttpStatus, Expr::val(code))
        .col_expr(A::Error, Expr::val(error))
        .exec(db)
        .await?;
    if error.is_none() {
        outbox::Entity::update_many()
            .filter(O::Id.eq(&job.key))
            .col_expr(O::Delivered, Expr::current_timestamp())
            .exec(db)
            .await?;
    }
    Ok(())
}

/// How many deliveries used up their attempts. Redelivering one takes it off the count.
pub async fn exhausted(db: &impl ConnectionTrait, application_id: &str) -> Result<u64> {
    let failed = queue::Entity::find()
        .inner_join(outbox::Entity)
        .filter(queue::Column::Consumer.eq("webhooks"))
        .filter(queue::Column::State.eq("dead"))
        .filter(outbox::Column::ApplicationId.eq(application_id));
    Ok(sea_orm::PaginatorTrait::count(failed, db).await?)
}

/// Page through an application's deliveries, including older events of one order.
pub async fn history(db: &DatabaseConnection, application_id: &str, data: &Value) -> Result<Value> {
    use sea_orm::{Condition, PaginatorTrait, sea_query::extension::postgres::PgExpr};
    let search = data["search"].as_str().unwrap_or("").trim();
    ensure!(search.len() <= 128, "INVALID_INPUT");
    let (requested_page, page_size) =
        crate::http::overview::resolve_page(data["page"].as_u64(), data["page_size"].as_u64())?;
    let mut base_count = queue::Entity::find()
        .inner_join(outbox::Entity)
        .filter(queue::Column::Consumer.eq("webhooks"))
        .filter(outbox::Column::ApplicationId.eq(application_id));
    let mut query = queue::Entity::find()
        .find_also_related(outbox::Entity)
        .filter(queue::Column::Consumer.eq("webhooks"))
        .filter(outbox::Column::ApplicationId.eq(application_id));
    if !search.is_empty() {
        let mut matches = Condition::any().add(outbox::Column::Id.eq(search));
        for key in ["id", "order_id", "credit_id", "tx"] {
            matches = matches.add(
                Expr::col((outbox::Entity, outbox::Column::Body))
                    .cast_json_field(key)
                    .eq(search),
            );
        }
        query = query.filter(matches.clone());
        base_count = base_count.filter(matches);
    }
    let state_filter = data["state"].as_str().filter(|s| !s.is_empty());
    if let Some(state) = state_filter {
        ensure!(
            ["pending", "running", "retry", "succeeded", "dead"].contains(&state),
            "INVALID_INPUT"
        );
        query = query.filter(queue::Column::State.eq(state));
    }
    let count_state = |state: &str| {
        base_count
            .clone()
            .filter(queue::Column::State.eq(state))
            .count(db)
    };
    let all = base_count.clone().count(db).await?;
    let pending = count_state("pending").await?;
    let running = count_state("running").await?;
    let retry = count_state("retry").await?;
    let succeeded = count_state("succeeded").await?;
    let dead = count_state("dead").await?;
    let total = match state_filter {
        Some("pending") => pending,
        Some("running") => running,
        Some("retry") => retry,
        Some("succeeded") => succeeded,
        Some("dead") => dead,
        _ => all,
    };
    let (page, pages, offset) = crate::http::overview::clamp_page(requested_page, page_size, total);
    if let Some(cursor) = data["cursor"].as_str().filter(|s| !s.is_empty()) {
        let before: i64 = cursor.parse().context("INVALID_CURSOR")?;
        query = query.filter(queue::Column::Id.lt(before));
    } else if offset > 0 {
        query = query.offset(offset);
    }
    let mut rows = query
        .order_by_desc(queue::Column::Id)
        .limit(page_size as u64 + 1)
        .all(db)
        .await?;
    let more = rows.len() > page_size;
    rows.truncate(page_size);
    let next = rows
        .last()
        .filter(|_| more)
        .map(|(job, _)| job.id.to_string());
    let mut history: HashMap<String, Vec<attempts::Model>> = HashMap::new();
    for attempt in attempts::Entity::find()
        .filter(attempts::Column::Delivery.is_in(rows.iter().map(|(job, _)| &job.task_key)))
        .order_by_desc(attempts::Column::LeaseVersion)
        .all(db)
        .await?
    {
        let list = history.entry(attempt.delivery.clone()).or_default();
        if list.len() < 50 {
            list.push(attempt);
        }
    }
    let deliveries: Vec<_> = rows
        .into_iter()
        .filter_map(|(job, delivery)| {
            let delivery = delivery?;
            let due =
                matches!(job.state.as_str(), "pending" | "running" | "retry").then_some(job.due);
            Some(json!({
                "id":delivery.id,"kind":delivery.body["type"],"state":job.state,
                "order":delivery.body["id"],"reference":delivery.body["order_id"],
                "credit_id":delivery.body["credit_id"],"tx":delivery.body["tx"],
                "amount":delivery.body["amount"],"token":delivery.body["token"],
                "attempts":job.attempts,"last_error":job.last_error,
                "due":due,"delivered":delivery.delivered,
                "history":history.remove(&job.task_key)
            }))
        })
        .collect();
    Ok(json!({
        "deliveries": deliveries,
        "next": next,
        "pagination": crate::http::overview::page_meta(page, page_size, total, pages),
        "counts": {
            "all": all,
            "pending": pending,
            "running": running,
            "retry": retry,
            "succeeded": succeeded,
            "dead": dead,
        },
    }))
}

pub async fn redeliver(
    db: &DatabaseTransaction,
    application_id: &str,
    delivery: &str,
) -> Result<()> {
    use outbox::Column as O;
    use queue::Column as J;
    let owned = outbox::Entity::find_by_id(delivery)
        .filter(O::ApplicationId.eq(application_id))
        .exists(db)
        .await?;
    ensure!(owned, "CONFLICT");
    let reset = queue::Entity::update_many()
        .filter(J::Consumer.eq("webhooks"))
        .filter(J::TaskKey.eq(delivery))
        .filter(J::State.is_in(["dead", "succeeded", "retry"]))
        .col_expr(J::State, Expr::val("pending"))
        .col_expr(J::Attempts, Expr::val(0))
        .col_expr(J::Due, Expr::current_timestamp())
        .col_expr(J::PublishedAt, Expr::val(None::<DateTimeWithTimeZone>))
        .col_expr(J::LastError, Expr::val(None::<String>))
        .exec(db)
        .await?;
    ensure!(reset.rows_affected == 1, "CONFLICT");
    Ok(())
}
