use super::documents::{CreateDeposit, Order, OrderDetails};
use crate::{App, client_ip, field, payments, response, storage};
use anyhow::{Context, Result, bail, ensure};
use axum::{
    body::Bytes,
    http::{Request, Uri},
};
use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    response::Response,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use httpsig_hyper::{
    MessageSignature, MessageSignatureReqSync,
    prelude::{AlgorithmName, SharedKey, message_component::HttpMessageComponentId},
};
use sea_orm::TransactionTrait;
use sea_orm::{ActiveModelTrait, EntityTrait, Set, sea_query::OnConflict};
use sea_orm::{ColumnTrait, QueryFilter, QuerySelect, Select};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use storage::entity::orders;
use storage::entity::{applications, requests};

fn asset(a: &storage::entity::assets::Model) -> Value {
    json!({
        "chain_id":a.chain,"token":a.symbol,"contract":a.contract,"decimals":a.decimals,
        "min_deposit":a.min_deposit.normalized().to_plain_string()
    })
}

pub async fn catalog(State(app): State<App>, Path(op): Path<String>) -> Response {
    response(match op.as_str() {
        "networks" => crate::blockchain::confirmations::catalog(&app)
            .await
            .map(Value::Array),
        "assets" => {
            use crate::storage::entity::assets::{Column, Entity};
            use sea_orm::QueryOrder;
            match Entity::find()
                .filter(Column::Enabled.eq(true))
                .filter(Column::Archived.eq(false))
                .order_by_asc(Column::Chain)
                .order_by_asc(Column::Symbol)
                .all(&app.db)
                .await
            {
                Ok(mut rows) => {
                    match crate::blockchain::settings::accepting(&app.db, Some(&app.networks)).await
                    {
                        Ok(accepting) => {
                            rows.retain(|row| accepting.contains(&row.chain));
                            let active = crate::hosted::available_assets(&app, rows).await;
                            Ok(Value::Array(active.iter().map(asset).collect()))
                        }
                        Err(error) => Err(error),
                    }
                }
                Err(error) => Err(error.into()),
            }
        }
        _ => Err(anyhow::anyhow!("NOT_FOUND")),
    })
}
/// Components a signature must cover, in this order.
const READ: [&str; 2] = ["@method", "@target-uri"];
const WRITE: [&str; 5] = [
    "@method",
    "@target-uri",
    "content-type",
    "content-digest",
    "idempotency-key",
];

pub async fn order(
    State(app): State<App>,
    Path(id): Path<String>,
    axum::Extension(ip): axum::Extension<client_ip::ClientIp>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let application_id = reader(&app, &uri, headers, ip).await?;
        ensure!(crate::shared::is_order_id(&id), "NOT_FOUND");
        Ok(json!(find(&app, &application_id, &id).await?))
    };
    response(result.await)
}

#[derive(serde::Deserialize)]
pub struct Older {
    cursor: Option<String>,
}

pub async fn transactions(
    State(app): State<App>,
    Path(id): Path<String>,
    Query(older): Query<Older>,
    axum::Extension(ip): axum::Extension<client_ip::ClientIp>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let result = async {
        let application_id = reader(&app, &uri, headers, ip).await?;
        ensure!(crate::shared::is_order_id(&id), "NOT_FOUND");
        let order = owned(&application_id, &id)
            .one(&app.db)
            .await?
            .context("NOT_FOUND")?;
        let page = payments::history::page(&app.db, &order, older.cursor.as_deref()).await?;
        Ok(json!(page))
    };
    response(result.await)
}

/// Returns the application that signed a GET request.
async fn reader(
    app: &App,
    uri: &Uri,
    headers: HeaderMap,
    ip: client_ip::ClientIp,
) -> Result<String> {
    let mut req = Request::get(format!("{}{uri}", app.origin)).body(Bytes::new())?;
    *req.headers_mut() = headers;
    authenticate(app, &req, &READ, ip).await
}

fn owned(application_id: &str, id: &str) -> Select<orders::Entity> {
    orders::Entity::find_by_id(id).filter(orders::Column::ApplicationId.eq(application_id))
}

pub async fn api(
    State(app): State<App>,
    Path(op): Path<String>,
    axum::Extension(ip): axum::Extension<client_ip::ClientIp>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    response(process(&app, &op, uri, headers, body, ip).await)
}

/// Checks everything about the signature except its value, and returns the
/// application ID and nonce it claims.
fn claims(req: &Request<Bytes>, required: &[&str], now: u64) -> Result<(String, String)> {
    let signed = required.iter().filter(|name| !name.starts_with('@'));
    for header in signed.chain(&["signature", "signature-input"]) {
        ensure!(
            req.headers().get_all(*header).iter().count() == 1,
            "UNAUTHORIZED"
        );
    }
    let params = req.get_signature_params().context("UNAUTHORIZED")?;
    ensure!(params.len() == 1, "UNAUTHORIZED");
    let (_, params) = params.first().context("UNAUTHORIZED")?;
    let nonce = params.nonce.as_deref().context("UNAUTHORIZED")?;
    ensure!(
        nonce.len() == 32
            && nonce
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            && params.alg.as_deref() == Some("hmac-sha256"),
        "UNAUTHORIZED"
    );
    ensure!(
        now.abs_diff(params.created.context("UNAUTHORIZED")?) <= 300,
        "UNAUTHORIZED"
    );
    let covered = required
        .iter()
        .map(|name| HttpMessageComponentId::try_from(*name))
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(params.covered_components == covered, "UNAUTHORIZED");
    let application_id = params.keyid.clone().context("UNAUTHORIZED")?;
    ensure!(
        crate::shared::is_application_id(&application_id),
        "UNAUTHORIZED"
    );
    Ok((application_id, nonce.to_owned()))
}

/// Returns the application that signed the request. Each nonce works once.
async fn authenticate(
    app: &App,
    req: &Request<Bytes>,
    required: &[&str],
    ip: client_ip::ClientIp,
) -> Result<String> {
    let now = chrono::Utc::now().timestamp() as u64;
    let (application_id, nonce) = claims(req, required, now)?;
    let stored = applications::Entity::find_by_id(&application_id)
        .one(&app.db)
        .await?
        .context("UNAUTHORIZED")?;
    let signing = SharedKey::from_base64(
        &AlgorithmName::HmacSha256,
        stored.api_key.as_deref().context("UNAUTHORIZED")?,
    )?;
    req.verify_message_signature_sync(&signing, Some(&application_id))
        .context("UNAUTHORIZED")?;
    ensure!(ip.allowed(&stored.ip_allowlist), "IP_NOT_ALLOWED");
    ensure!(stored.enabled, "APPLICATION_DISABLED");
    let claimed: Option<String> = redis::cmd("SET")
        .arg(format!("nonce:{application_id}:{nonce}"))
        .arg(1)
        .arg("NX")
        .arg("EX")
        .arg(610)
        .query_async(&mut app.auth.clone())
        .await?;
    ensure!(claimed.is_some(), "UNAUTHORIZED");
    Ok(application_id)
}

async fn find(app: &App, application_id: &str, id: &str) -> Result<Order> {
    let (order, pending_transactions) =
        crate::hosted::snapshot_for_order(app, application_id, id).await?;
    let assets = crate::hosted::options(app, &order)
        .await?
        .iter()
        .map(asset)
        .collect();
    let slots = payments::address_limits::slots(&app.db, &order.id).await?;
    let address_limit = payments::address_limits::maximum(&order.kind);
    let next_address_at = payments::address_limits::next_time(&slots)
        .filter(|time| *time > chrono::Utc::now() && slots.len() < address_limit as usize)
        .map(|time| time.to_utc());
    let addresses = slots
        .iter()
        .map(|row| super::documents::ReceivingAddress {
            slot: row.slot,
            address: row.address.to_string(),
        })
        .collect();
    let common = OrderDetails {
        id: order.id,
        order_id: order.reference,
        status: order.status,
        currency: order.fiat,
        addresses,
        address_limit,
        next_address_at,
        assets,
        pending_transactions,
    };
    let paid = order.paid.normalized().to_plain_string();
    Ok(match order.kind.as_str() {
        "payment" => Order::Payment {
            common,
            expires_at: order.expires_at.map(|end| end.to_utc()),
            amount: order.amount.normalized().to_plain_string(),
            paid,
            tolerance: order.tolerance.normalized().to_plain_string(),
            mixed: order.mixed,
            url: payments::orders::link(
                &app.origin,
                order.token.as_deref().context("Missing checkout token")?,
            ),
        },
        "deposit" => Order::Deposit {
            common,
            received: paid,
            credited: order.credited.normalized().to_plain_string(),
            credit_precision: order
                .deposit_precision
                .context("Missing deposit precision")?,
            convert_other_tokens: order.mixed,
        },
        _ => bail!("Unknown order kind"),
    })
}

async fn process(
    app: &App,
    op: &str,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
    ip: client_ip::ClientIp,
) -> Result<Value> {
    ensure!(
        headers
            .get("content-type")
            .is_some_and(|v| v == "application/json")
            && !headers.contains_key("content-encoding"),
        "INVALID_CONTENT_TYPE"
    );
    let mut req = Request::post(format!("{}{uri}", app.origin)).body(body)?;
    *req.headers_mut() = headers;
    let key = req
        .headers()
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .filter(|key| (1..=128).contains(&key.len()))
        .context("INVALID_KEY")?;
    let digest = format!("sha-256=:{}:", STANDARD.encode(Sha256::digest(req.body())));
    ensure!(
        req.headers()
            .get("content-digest")
            .is_some_and(|v| v == &digest),
        "UNAUTHORIZED"
    );
    let application_id = authenticate(app, &req, &WRITE, ip).await?;
    let application_id = application_id.as_str();
    let mut data: Value = serde_json::from_slice(req.body()).context("INVALID_INPUT")?;
    ensure!(data.is_object(), "INVALID_INPUT");
    if matches!(
        op,
        "addresses" | "payment-cancellations" | "deposit-sessions" | "transactions"
    ) {
        ensure!(crate::shared::is_order_id(field(&data, "id")?), "NOT_FOUND");
    }
    if op == "addresses" {
        // Assigning an address twice returns the same one, so nothing is stored
        // for the key and the amounts are always current.
        let order = owned(application_id, field(&data, "id")?)
            .one(&app.db)
            .await?
            .context("NOT_FOUND")?;
        return Ok(json!(
            payments::checkout::address(app, &order, &data).await?
        ));
    }
    let payload = json!({"operation":op,"data":data});
    let tx = app.db.begin().await?;
    let request = requests::ActiveModel {
        application_id: Set(application_id.into()),
        key: Set(key.into()),
        payload: Set(payload.clone()),
        response: Set(None),
    };
    let inserted = requests::Entity::insert(request)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(&tx)
        .await?;
    if inserted == 0 {
        let existing = requests::Entity::find_by_id((application_id.to_owned(), key.to_owned()))
            .one(&tx)
            .await?
            .context("CONFLICT")?;
        ensure!(existing.payload == payload, "CONFLICT");
        tx.commit().await?;
        return existing.response.context("CONFLICT");
    }
    let answer = match op {
        "deposits" => {
            let account: CreateDeposit = serde_json::from_value(data).context("INVALID_INPUT")?;
            ensure!(!account.order_id.is_empty(), "INVALID_INPUT");
            let input = json!({
                "kind": "deposit",
                "reference": account.order_id,
                "payment_options": account.payment_options,
            });
            payments::orders::create(
                &tx,
                &app.origin,
                Some(&app.networks),
                application_id,
                &input,
            )
            .await?
        }
        "payments" => {
            data["kind"] = json!("payment");
            data["reference"] = data["order_id"].clone();
            data["fiat"] = data["currency"].clone();
            field(&data, "reference")?;
            payments::orders::create(&tx, &app.origin, Some(&app.networks), application_id, &data)
                .await?
        }
        "payment-cancellations" => {
            let id = field(&data, "id")?;
            let order = owned(application_id, id)
                .filter(orders::Column::Kind.eq("payment"))
                .lock_exclusive()
                .one(&tx)
                .await?
                .context("NOT_FOUND")?;
            ensure!(order.status == "open", "CLOSED");
            payments::orders::close(&tx, application_id, id).await?;
            json!({"id":id,"status":"closed"})
        }
        "deposit-sessions" => {
            let order = owned(application_id, field(&data, "id")?)
                .filter(orders::Column::Kind.eq("deposit"))
                .one(&tx)
                .await?
                .context("NOT_FOUND")?;
            super::widget::create(app, &order).await?
        }
        "transactions" => {
            let order = owned(application_id, field(&data, "id")?)
                .one(&tx)
                .await?
                .context("NOT_FOUND")?;
            let chain =
                serde_json::from_value(data["chain_id"].clone()).context("INVALID_CHAIN")?;
            crate::blockchain::submission::verify_order(app, &tx, &order.id, chain, None, &data)
                .await?
        }
        _ => bail!("NOT_FOUND"),
    };
    requests::ActiveModel {
        application_id: Set(application_id.into()),
        key: Set(key.into()),
        response: Set(Some(answer.clone())),
        ..Default::default()
    }
    .update(&tx)
    .await?;
    tx.commit().await?;
    Ok(answer)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn vectors() -> Result<Value> {
        Ok(serde_json::from_str(include_str!(
            "../../resources/signing-vectors.json"
        ))?)
    }
    #[test]
    fn published_requests_pass_the_signature_check() -> Result<()> {
        let vectors = vectors()?;
        let key = SharedKey::from_base64(
            &AlgorithmName::HmacSha256,
            field(&vectors, "api_secret_base64")?,
        )?;
        let id = field(&vectors, "application_id")?;
        let clock = vectors["clock_unix_seconds"].as_u64().unwrap();
        for sample in vectors["requests"].as_array().unwrap() {
            let method = field(sample, "method")?;
            let mut builder = Request::builder().method(method).uri(field(sample, "uri")?);
            for (name, value) in sample["headers"].as_object().unwrap() {
                builder = builder.header(name, value.as_str().unwrap());
            }
            let body = sample["body"].as_str().unwrap().to_owned();
            let request = builder.body(Bytes::from(body))?;
            let required: &[&str] = if method == "GET" { &READ } else { &WRITE };
            assert_eq!(claims(&request, required, clock)?.0, id);
            assert!(claims(&request, required, clock + 301).is_err());
            request.verify_message_signature_sync(&key, Some(id))?;
        }
        Ok(())
    }
    #[test]
    fn published_webhooks_match_the_delivered_format() -> Result<()> {
        let vectors = vectors()?;
        let webhook = standardwebhooks::Webhook::new(field(&vectors, "webhook_secret")?)?;
        let spec = json!(<crate::events::Receipt as utoipa::PartialSchema>::schema());
        let fields: Vec<_> = spec["properties"].as_object().unwrap().keys().collect();
        for sample in vectors["webhook_attempts"].as_array().unwrap() {
            let headers = &sample["headers"];
            let body = field(sample, "body")?;
            let signature = webhook.sign(
                field(headers, "webhook-id")?,
                field(headers, "webhook-timestamp")?.parse()?,
                body.as_bytes(),
            )?;
            assert_eq!(headers["webhook-signature"], signature);
            let body: Value = serde_json::from_str(body)?;
            let mut sent: Vec<_> = body.as_object().unwrap().keys().collect();
            sent.sort();
            let mut fields = fields.clone();
            fields.sort();
            assert_eq!(sent, fields);
        }
        Ok(())
    }
}
