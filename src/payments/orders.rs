use crate::storage::bytes::Address;
use crate::storage::entity::{applications, assets, orders};
use crate::{blockchain::settings, field, hosted, id, key, rates};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use rates::{code, decimal};
use sea_orm::ConnectionTrait;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set, sea_query::OnConflict};
use serde_json::{Value, json};

pub fn link(origin: &str, token: &str) -> String {
    format!("{origin}/pay/{token}")
}

fn redirect_url(value: &Value) -> Result<Option<String>> {
    if value.is_null() {
        return Ok(None);
    }
    let raw = value.as_str().context("INVALID_REDIRECT_URL")?;
    ensure!(
        raw.len() <= 2048 && !raw.chars().any(char::is_whitespace),
        "INVALID_REDIRECT_URL"
    );
    let url = url::Url::parse(raw).context("INVALID_REDIRECT_URL")?;
    ensure!(
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "INVALID_REDIRECT_URL"
    );
    Ok(Some(url.into()))
}

fn payment_expiry(value: &Value) -> Result<Option<DateTime<Utc>>> {
    if value.is_null() {
        return Ok(None);
    }
    let raw = value.as_str().context("INVALID_EXPIRES_AT")?;
    let end = DateTime::parse_from_rfc3339(raw).context("INVALID_EXPIRES_AT")?;
    // Store and return the same precision as PostgreSQL.
    let end =
        DateTime::from_timestamp_micros(end.timestamp_micros()).context("INVALID_EXPIRES_AT")?;
    ensure!(end > Utc::now(), "INVALID_EXPIRES_AT");
    Ok(Some(end))
}

async fn payment_options(
    db: &impl ConnectionTrait,
    networks: Option<&crate::networks::Networks>,
    request: &Value,
) -> Result<Option<Value>> {
    if request.is_null() {
        return Ok(None);
    }
    let choices = request.as_array().context("INVALID_OPTIONS")?;
    ensure!((1..=128).contains(&choices.len()), "INVALID_OPTIONS");
    let enabled = assets::Entity::find()
        .filter(assets::Column::Enabled.eq(true))
        .filter(assets::Column::Archived.eq(false))
        .limit(512)
        .all(db)
        .await?;
    let accepting = settings::accepting(db, networks).await?;
    let mut ids = std::collections::BTreeSet::new();
    for option in choices {
        let chain = option["chain_id"].as_i64().context("INVALID_CHAIN")?;
        let token = code(field(option, "token")?)?;
        let mut matches = enabled.iter().filter(|a| {
            hosted::connected(a, networks)
                && accepting.contains(&a.chain)
                && i64::from(a.chain) == chain
                && a.symbol == token
                && option["contract"]
                    .as_str()
                    .is_none_or(|c| c.parse::<Address>().is_ok_and(|c| c == a.contract))
        });
        let asset = matches.next().context("ASSET_DISABLED")?;
        ensure!(matches.next().is_none(), "AMBIGUOUS_ASSET");
        ids.insert(asset.id.clone());
    }
    Ok(Some(json!(ids)))
}

pub async fn close(
    tx: &sea_orm::DatabaseTransaction,
    application_id: &str,
    id: &str,
) -> Result<()> {
    use sea_orm::sea_query::Expr;
    let changed = orders::Entity::update_many()
        .filter(orders::Column::Id.eq(id))
        .filter(orders::Column::ApplicationId.eq(application_id))
        .filter(orders::Column::Status.eq("open"))
        .col_expr(orders::Column::Status, Expr::val("closed"))
        .col_expr(orders::Column::Closes, Expr::cust("now()"))
        .exec(tx)
        .await?;
    ensure!(changed.rows_affected == 1, "CONFLICT");
    crate::events::append(
        tx,
        Some(application_id),
        id,
        crate::events::Event::Closed,
        None,
    )
    .await?;
    Ok(())
}

/// Nothing in a disabled application can be used. Funds already sent still settle.
pub async fn require_enabled(
    db: &impl ConnectionTrait,
    application_id: &str,
) -> Result<applications::Model> {
    let application = applications::Entity::find_by_id(application_id)
        .one(db)
        .await?
        .context("NOT_FOUND")?;
    ensure!(application.enabled, "APPLICATION_DISABLED");
    Ok(application)
}

pub async fn require_token(
    db: &impl ConnectionTrait,
    networks: Option<&crate::networks::Networks>,
    currency: &str,
    options: Option<&Value>,
) -> Result<()> {
    // Only a token named by the currency can be deposited, so one must be available.
    let mut accepted = assets::Entity::find()
        .filter(assets::Column::Enabled.eq(true))
        .filter(assets::Column::Archived.eq(false))
        .filter(assets::Column::Symbol.eq(currency));
    if let Some(ids) = options {
        let ids: Vec<String> = serde_json::from_value(ids.clone())?;
        accepted = accepted.filter(assets::Column::Id.is_in(ids));
    }
    let accepted = accepted.limit(128).all(db).await?;
    let accepting = settings::accepting(db, networks).await?;
    ensure!(
        accepted
            .iter()
            .any(|a| hosted::connected(a, networks) && accepting.contains(&a.chain)),
        "ASSET_DISABLED"
    );
    Ok(())
}

pub async fn create(
    db: &sea_orm::DatabaseTransaction,
    origin: &str,
    networks: Option<&crate::networks::Networks>,
    application_id: &str,
    d: &Value,
) -> Result<Value> {
    let settings = require_enabled(db, application_id).await?;
    let deposit = d["kind"] == "deposit";
    let kind = if deposit { "deposit" } else { "payment" };
    let number = id(if deposit { "dep" } else { "pay" });
    let reference = d["reference"]
        .as_str()
        .filter(|v| !v.is_empty())
        .unwrap_or(&number);
    ensure!(reference.len() <= 128, "INVALID_REFERENCE");
    let (currency, mixed, precision) = if deposit {
        ensure!(
            d.get("fiat").is_none()
                && d.get("mixed").is_none()
                && d.get("amount").is_none()
                && d.get("expires_at").is_none(),
            "INVALID_INPUT"
        );
        (
            settings.deposit_currency,
            settings.deposit_convert,
            Some(settings.deposit_precision),
        )
    } else {
        (
            code(field(d, "fiat")?)?,
            d["mixed"].as_bool().unwrap_or(true),
            None,
        )
    };
    let (amount, tolerance) = if deposit {
        (0.into(), 0.into())
    } else {
        let amount = decimal(field(d, "amount")?, false)?.parse::<bigdecimal::BigDecimal>()?;
        let tolerance = decimal(d["tolerance"].as_str().unwrap_or("0"), true)?.parse()?;
        ensure!(amount > tolerance, "INVALID_AMOUNT");
        (amount, tolerance)
    };
    let options = payment_options(db, networks, &d["payment_options"]).await?;
    if deposit && !mixed {
        require_token(db, networks, &currency, options.as_ref()).await?;
    }
    let token = (!deposit).then(key);
    let expires_at = payment_expiry(&d["expires_at"])?;
    let model = orders::ActiveModel {
        expires_at: Set(expires_at.map(|end| end.fixed_offset())),
        payment_options: Set(options),
        redirect_url: Set(if deposit {
            None
        } else {
            redirect_url(&d["redirect_url"])?
        }),
        id: Set(number.clone()),
        application_id: Set(application_id.into()),
        reference: Set(reference.to_owned()),
        token: Set(token.clone()),
        kind: Set(kind.into()),
        fiat: Set(currency),
        deposit_precision: Set(precision),
        amount: Set(amount),
        tolerance: Set(tolerance),
        mixed: Set(mixed),
        ..Default::default()
    };
    let n = orders::Entity::insert(model)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(db)
        .await?;
    ensure!(n == 1, "CONFLICT");
    crate::events::append(
        db,
        Some(application_id),
        &number,
        crate::events::Event::Created { deposit },
        None,
    )
    .await?;
    Ok(match token {
        Some(token) => {
            json!({"id":number,"token":token,"url":link(origin, &token),"expires_at":expires_at})
        }
        None => json!({"id":number}),
    })
}
