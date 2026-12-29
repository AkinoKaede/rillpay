use crate::{App, auth, hosted::payment, response};
use anyhow::Result;
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use futures_util::stream;
use sea_orm::sqlx::postgres::PgListener;
use std::{
    convert::Infallible,
    time::{Duration, Instant},
};
use tokio::sync::{broadcast::error::RecvError, watch};

/// Minimum interval between repeated session re-validations on an open SSE stream.
const AUTH_RECHECK_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Change(Option<String>, String);

pub async fn rpc_changed(app: &App) -> Result<()> {
    notify_global(app, "rpc").await
}

pub async fn rbac_changed(app: &App) -> Result<()> {
    notify_global(app, "rbac").await
}

async fn notify_global(app: &App, aggregate: &str) -> Result<()> {
    use sea_orm::{
        ConnectionTrait,
        sea_query::{Expr, Func, Query},
    };
    let notify = Func::cust("pg_notify")
        .arg(Expr::val("rillpay_changes"))
        .arg(Expr::val(serde_json::json!([null, aggregate]).to_string()));
    app.db
        .query_one(&Query::select().expr(notify).to_owned())
        .await?;
    Ok(())
}

async fn forward(app: &App, stop: &mut watch::Receiver<bool>) -> Result<()> {
    let mut listener = PgListener::connect_with(app.db.get_postgres_connection_pool()).await?;
    listener.listen("rillpay_changes").await?;
    loop {
        let msg = tokio::select! {
            biased;
            _ = stop.changed() => return Ok(()),
            msg = listener.recv() => msg?,
        };
        let (application_id, aggregate): (Option<String>, String) =
            serde_json::from_str(msg.payload())?;
        if application_id.is_none() && aggregate == "rbac" {
            app.roles.invalidate().await;
        }
        let _ = app.changes.send(Change(application_id, aggregate));
    }
}
pub async fn listen(app: App, mut stop: watch::Receiver<bool>) {
    while !*stop.borrow() {
        if let Err(err) = forward(&app, &mut stop).await {
            tracing::warn!(%err, "Change feed disconnected");
        }
        if crate::shared::sleep_or_stop(Duration::from_secs(2), &mut stop).await {
            break;
        }
    }
}

enum Scope {
    Checkout {
        order: String,
        token: String,
    },
    /// The link was replaced, so its last event is out and the stream ends.
    Ended,
    Application {
        id: String,
        headers: HeaderMap,
        checked_at: Instant,
    },
}

async fn authorize(app: &App, headers: &HeaderMap, application_id: &str) -> Result<()> {
    let user = auth::user(app, headers).await?;
    let application_id = crate::types::ApplicationId::parse(application_id)?;
    crate::identity::rbac::authorize_action(
        &user,
        "overview",
        application_id.as_str(),
        &serde_json::Value::Null,
    )?;
    Ok(())
}

fn subscribe(app: App, scope: Scope) -> Response {
    let rx = app.changes.subscribe();
    let events = stream::unfold((app, scope, rx), |(app, mut scope, mut rx)| async move {
        loop {
            if matches!(scope, Scope::Ended) {
                return None;
            }
            let mut event = "refresh";
            let relevant = match rx.recv().await {
                Err(RecvError::Closed) => return None,
                Err(RecvError::Lagged(_)) => true,
                Ok(Change(application_id, aggregate)) => match &scope {
                    Scope::Checkout { order, .. } => order == &aggregate,
                    Scope::Ended => false,
                    Scope::Application { id, .. } => {
                        if application_id.is_none() && aggregate == "rpc" {
                            event = "rpc";
                        }
                        application_id.as_ref().is_none_or(|m| m == id)
                    }
                },
            };
            if !relevant {
                continue;
            }
            if let Scope::Application {
                id,
                headers,
                checked_at,
            } = &mut scope
                && checked_at.elapsed() >= AUTH_RECHECK_INTERVAL
            {
                if authorize(&app, headers, id).await.is_err() {
                    return None;
                }
                *checked_at = Instant::now();
            }
            if let Scope::Checkout { token, .. } = &scope
                && !matches!(payment(&app, token).await, Ok(Some(_)))
            {
                scope = Scope::Ended;
            }
            return Some((
                Ok::<_, Infallible>(Event::default().data(event)),
                (app, scope, rx),
            ));
        }
    });
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}

pub async fn checkout(State(app): State<App>, Path(token): Path<String>) -> Response {
    match payment(&app, &token).await {
        Ok(Some(order)) => subscribe(
            app,
            Scope::Checkout {
                order: order.id,
                token,
            },
        ),
        Ok(None) => response(Err(anyhow::anyhow!("NOT_FOUND"))),
        Err(err) => response(Err(err)),
    }
}

pub async fn application(
    State(app): State<App>,
    Path(application_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    match authorize(&app, &headers, &application_id).await {
        Ok(()) => subscribe(
            app,
            Scope::Application {
                id: application_id,
                headers,
                checked_at: Instant::now(),
            },
        ),
        Err(err) => response(Err(err)),
    }
}
