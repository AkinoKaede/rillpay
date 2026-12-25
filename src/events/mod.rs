pub mod dispatcher;

use crate::{
    payments::settlement::Outcome,
    storage::{
        bytes::{Address, Bytes32},
        entity::{aggregate_versions, applications, domain_events, event_outbox},
    },
};
use anyhow::Result;
use sea_orm::{
    ActiveValue::Set,
    ColumnTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, QueryFilter, QuerySelect,
    sea_query::{Expr, ExprTrait, Func, OnConflict, Query},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

/// One confirmed transfer and its effect on the order. Every event has every field.
/// Fields that do not apply are null.
#[derive(Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = WebhookEvent)]
pub struct Receipt {
    #[serde(rename = "type")]
    pub outcome: Outcome,
    /// `RillPay` ID of the payment or deposit account.
    #[schema(example = "dep_4HtNK2wP9xCv7rFm5SqB3yAd")]
    pub id: String,
    /// Your ID.
    #[schema(example = "user-105")]
    pub order_id: String,
    #[schema(example = 8453)]
    pub chain_id: i32,
    #[schema(example = "0x5c504ed432cb51138bcf09aa5e8a410dd4a1e204ef84bfed1be16dfba1b22060")]
    pub tx: String,
    /// Index of the event log, or -1 for a native transfer.
    #[schema(example = 4)]
    pub log_index: i32,
    #[schema(example = 21_500_000)]
    pub block: i64,
    /// Address that received the transfer.
    #[schema(value_type = String, example = "0x3f5CE5FBFe3E9af3971dD833D26bA9b5C936f0bE")]
    pub address: Address,
    /// Token contract. The zero address stands for the native token.
    #[schema(value_type = String, example = "0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913")]
    pub contract: Address,
    /// Token symbol, or null for a token that is not in your assets.
    #[schema(required, example = "USDC")]
    pub token: Option<String>,
    /// Amount in the smallest unit of the token.
    #[schema(example = "6000000")]
    pub units: String,
    /// Amount in `token`, or null when the decimals are not known.
    #[schema(required, example = "6.000000")]
    pub amount: Option<String>,
    /// Currency specified by the application for this order. Applies to `value` and `credit`.
    #[schema(example = "USD")]
    pub currency: String,
    /// Value of the transfer in `currency`, or null when it was not priced.
    #[schema(required, example = "6")]
    pub value: Option<String>,
    /// Amount of `token` that equals one unit of `currency`.
    #[schema(required, example = "1")]
    pub rate: Option<String>,
    /// Amount to credit now, in `currency`. Includes carried fractions from earlier qualifying deposits on the account.
    #[schema(required, example = "11")]
    pub credit: Option<String>,
    /// ID of this credit. Apply each one once.
    #[schema(required, example = "crd_6YbmQ8sE3fJz9LvR2tXn7WaC")]
    pub credit_id: Option<String>,
    /// Why the transfer needs a review, otherwise null.
    #[schema(required, value_type = Option<crate::http::documents::ReviewReason>)]
    pub reason: Option<String>,
}

pub enum Event<'a> {
    Created {
        deposit: bool,
    },
    Closed,
    Settled(&'a Receipt),
    BalanceChanged {
        quote: &'a str,
        balance: String,
        tx: Bytes32,
    },
    AssetMinimumChanged {
        from: String,
        to: String,
    },
    SettingsChanged,
    SweepSettingsChanged,
    RateUpdated,
}

impl Event<'_> {
    fn encode(&self) -> Result<(String, Value)> {
        let (kind, payload) = match self {
            Self::Created { deposit: true } => ("deposit.created", json!({})),
            Self::Created { deposit: false } => ("payment.created", json!({})),
            Self::Closed => ("order.closed", json!({})),
            Self::Settled(receipt) => {
                let payload = serde_json::to_value(receipt)?;
                return Ok((crate::field(&payload, "type")?.to_owned(), payload));
            }
            Self::BalanceChanged { quote, balance, tx } => (
                "balance.changed",
                json!({"quote":quote,"balance":balance,"tx":tx}),
            ),
            Self::AssetMinimumChanged { from, to } => {
                ("asset.minimum_changed", json!({"from":from,"to":to}))
            }
            Self::SettingsChanged => ("application.settings_changed", json!({})),
            Self::SweepSettingsChanged => ("sweeps.settings_changed", json!({})),
            Self::RateUpdated => ("rate.updated", json!({})),
        };
        Ok((kind.to_owned(), payload))
    }
}

// Version allocation, immutable fact, routing snapshot and wake-up share the caller's commit.
pub async fn append(
    db: &DatabaseTransaction,
    application_id: Option<&str>,
    aggregate: &str,
    event: Event<'_>,
    cause: Option<Uuid>,
) -> Result<Uuid> {
    let id = Uuid::now_v7();
    let webhook = matches!(event, Event::Settled(_));
    let (kind, payload) = event.encode()?;
    // Updating the counter row serializes concurrent events of one aggregate.
    use aggregate_versions::{Column as V, Entity as Versions};
    let version = Versions::insert(aggregate_versions::ActiveModel {
        aggregate: Set(aggregate.into()),
        version: Set(1),
    })
    .on_conflict(
        OnConflict::column(V::Aggregate)
            .value(V::Version, Expr::col((Versions, V::Version)).add(1))
            .to_owned(),
    )
    .exec_with_returning(db)
    .await?
    .version;
    domain_events::Entity::insert(domain_events::ActiveModel {
        id: Set(id),
        application_id: Set(application_id.map(Into::into)),
        aggregate: Set(aggregate.into()),
        version: Set(version),
        kind: Set(kind),
        payload: Set(payload),
        correlation_id: Set(cause.unwrap_or(id)),
        causation_id: Set(cause),
        ..Default::default()
    })
    .exec_without_returning(db)
    .await?;
    let endpoint = match application_id.filter(|_| webhook) {
        Some(application_id) => applications::Entity::find_by_id(application_id)
            .filter(applications::Column::HookKey.is_not_null())
            .select_only()
            .column(applications::Column::Webhook)
            .into_tuple::<Option<String>>()
            .one(db)
            .await?
            .flatten(),
        None => None,
    };
    event_outbox::Entity::insert(event_outbox::ActiveModel {
        event_id: Set(id),
        endpoint: Set(endpoint),
    })
    .exec_without_returning(db)
    .await?;
    notify(db, application_id, aggregate).await?;
    Ok(id)
}

/// Wake live dashboards and checkouts once the caller commits.
pub async fn notify(
    db: &DatabaseTransaction,
    application_id: Option<&str>,
    aggregate: &str,
) -> Result<()> {
    let call = Func::cust("pg_notify")
        .arg(Expr::val("rillpay_changes"))
        .arg(Expr::val(json!([application_id, aggregate]).to_string()));
    db.query_one(&Query::select().expr(call).to_owned()).await?;
    Ok(())
}
