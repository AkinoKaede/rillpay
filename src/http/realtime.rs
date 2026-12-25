use crate::{App, auth, field, hosted::payment, response};
use anyhow::{Result, ensure};
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
};
use casbin::CoreApi;
use futures_util::stream;
use sea_orm::sqlx::postgres::PgListener;
use std::{convert::Infallible, time::Duration};
use tokio::sync::broadcast::error::RecvError;

#[derive(Clone)]
pub struct Change(Option<String>, String);

pub async fn rpc_changed(app: &App) -> Result<()> {
    use sea_orm::{
        ConnectionTrait,
        sea_query::{Expr, Func, Query},
    };
    let notify = Func::cust("pg_notify")
        .arg(Expr::val("rillpay_changes"))
        .arg(Expr::val(serde_json::json!([null, "rpc"]).to_string()));
    app.db
        .query_one(&Query::select().expr(notify).to_owned())
        .await?;
    Ok(())
}
async fn forward(app: &App) -> Result<()> {
    let mut listener = PgListener::connect_with(app.db.get_postgres_connection_pool()).await?;
    listener.listen("rillpay_changes").await?;
    loop {
        let msg = listener.recv().await?;
        let (application_id, aggregate) = serde_json::from_str(msg.payload())?;
        let _ = app.changes.send(Change(application_id, aggregate));
    }
}
pub async fn listen(app: App) {
    loop {
        if let Err(err) = forward(&app).await {
            tracing::warn!(%err,"Change feed disconnected");
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

enum Scope {
    Checkout {
        order: String,
        token: String,
    },
    /// The link was replaced, so its last event is out and the stream ends.
    Ended,
    Application(String, HeaderMap),
}

async fn authorize(app: &App, headers: &HeaderMap, application_id: &str) -> Result<()> {
    let user = auth::user(app, headers).await?;
    ensure!(
        crate::shared::is_application_id(application_id),
        "NOT_FOUND"
    );
    ensure!(
        app.policy.enforce((
            field(&user, "role")?,
            user["application_id"].as_str().unwrap_or(""),
            application_id,
            "overview"
        ))?,
        "FORBIDDEN"
    );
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
                    Scope::Application(id, _) => {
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
            if let Scope::Application(id, headers) = &scope
                && authorize(&app, headers, id).await.is_err()
            {
                return None;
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
        Ok(()) => subscribe(app, Scope::Application(application_id, headers)),
        Err(err) => response(Err(err)),
    }
}
