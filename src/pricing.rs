use crate::{App, bounded_json, storage};
use anyhow::{Context, Result, ensure};
use bigdecimal::BigDecimal;
use sea_orm::{
    ConnectionTrait, EntityTrait, QueryFilter, QuerySelect, SelectExt, Set, TransactionTrait,
    sea_query::{Expr, ExprTrait, OnConflict, extension::postgres::PgExpr},
};
use serde_json::{Value, json};
use std::{str::FromStr, time::Duration};
use storage::entity::{config, market, rates as fixed};

/// Floor a positive transfer at ledger precision. Divide integer units so even
/// a uint256 amount cannot lose low digits to decimal division's precision cap.
pub fn ledger_value(amount: &BigDecimal, rate: &BigDecimal) -> BigDecimal {
    const SCALE: i64 = 48;
    let (divisor, rate_scale) = rate.as_bigint_and_exponent();
    let scaled = amount.with_scale(SCALE + rate_scale);
    let (units, _) = scaled.as_bigint_and_exponent();
    BigDecimal::new(units / divisor, SCALE).normalized()
}

pub fn decimal(input: &str, zero_allowed: bool) -> Result<&str> {
    ensure!(
        input.len() <= 60 && input.bytes().all(|c| c.is_ascii_digit() || c == b'.'),
        "INVALID_AMOUNT"
    );
    let value = BigDecimal::from_str(input).context("INVALID_AMOUNT")?;
    ensure!(value > 0 || (zero_allowed && value == 0), "INVALID_AMOUNT");
    Ok(input)
}
pub fn code(input: &str) -> Result<String> {
    if input.eq_ignore_ascii_case("USDC.e") {
        return Ok("USDC.e".into());
    }
    if input.eq_ignore_ascii_case("cbBTC") {
        return Ok("cbBTC".into());
    }
    ensure!(
        (1..=12).contains(&input.len()) && input.bytes().all(|c| c.is_ascii_alphanumeric()),
        "INVALID_CURRENCY"
    );
    Ok(input.to_ascii_uppercase())
}

fn rate_url(root: Option<&str>, base: &str) -> String {
    let root = root
        .filter(|url| !url.is_empty())
        .unwrap_or("https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies");
    format!("{}/{base}.json", root.trim_end_matches('/'))
}

fn parse_rates(payload: &Value, base: &str) -> Result<Value> {
    let prices = payload[base].as_object().context("RATE_UNAVAILABLE")?;
    let mut valid: serde_json::Map<_, _> = prices
        .iter()
        .filter_map(|(symbol, v)| {
            let number = match v {
                Value::String(text) => text.parse::<BigDecimal>(),
                _ => v.as_number()?.to_string().parse(),
            }
            .ok()?;
            if number.fractional_digit_count().unsigned_abs() > 60 {
                return None;
            }
            let value = number.normalized().to_plain_string();
            decimal(&value, false).ok()?;
            Some((symbol.to_ascii_uppercase(), json!(value)))
        })
        .collect();
    if let Some(rate) = valid.remove("USDC.E") {
        valid.insert("USDC.e".into(), rate);
    }
    if let Some(rate) = valid.remove("CBBTC") {
        valid.insert("cbBTC".into(), rate);
    }
    // Only inherit a market quote when the feed omits the variant. Asset
    // identities, manually configured rates and settlement rules stay separate.
    for (variant, underlying) in [
        ("USDC.e", "USDC"),
        ("USDT0", "USDT"),
        ("USDS", "DAI"),
        ("FDUSD", "USD"),
        ("FDUSD", "USDC"),
        ("PYUSD", "USD"),
        ("PYUSD", "USDC"),
        ("WETH", "ETH"),
        ("WBTC", "BTC"),
        ("cbBTC", "BTC"),
    ] {
        if let Some(rate) = valid.get(underlying).cloned() {
            valid.entry(variant).or_insert(rate);
        }
    }
    ensure!(!valid.is_empty(), "RATE_UNAVAILABLE");
    Ok(Value::Object(valid))
}

pub async fn refresh(app: &App, fiat: &str, ttl: i32) -> Result<()> {
    // Expire a failed fetch before the first job retry. Successful fetches
    // extend this token to the configured cache lifetime.
    let lease_key = format!("refresh:{fiat}:{ttl}");
    let owner = uuid::Uuid::now_v7().to_string();
    let lease: bool = redis::cmd("SET")
        .arg(&lease_key)
        .arg(&owner)
        .arg("NX")
        .arg("EX")
        .arg(15)
        .query_async::<Option<String>>(&mut app.cache.clone())
        .await?
        .is_some();
    if !lease {
        return Ok(());
    }
    let base = fiat.to_ascii_lowercase();
    let url = rate_url(std::env::var("RATE_API_URL").ok().as_deref(), &base);
    let response = app.http.get(url).send().await?.error_for_status()?;
    let payload = bounded_json(response, 524288).await?;
    let prices = parse_rates(&payload, &base)?;
    let tx = app.db.begin().await?;
    market::Entity::insert(market::ActiveModel {
        fiat: Set(fiat.into()),
        prices: Set(prices),
        updated: Set(chrono::Utc::now().fixed_offset()),
    })
    .on_conflict(
        OnConflict::column(market::Column::Fiat)
            .update_columns([market::Column::Prices, market::Column::Updated])
            .to_owned(),
    )
    .exec(&tx)
    .await?;
    crate::events::append(&tx, None, fiat, crate::events::Event::RateUpdated, None).await?;
    tx.commit().await?;
    let _:i64=redis::Script::new(
        "if redis.call('GET', KEYS[1]) == ARGV[1] then return redis.call('EXPIRE', KEYS[1], ARGV[2]) end return 0"
    ).key(lease_key).arg(owner).arg(ttl).invoke_async(&mut app.cache.clone()).await?;
    Ok(())
}
/// Fetch the prices of one currency if they are missing or older than the cache lifetime.
pub async fn refresh_stale(app: &App, fiat: &str) -> Result<()> {
    let config = config::Entity::find_by_id(true)
        .one(&app.db)
        .await?
        .context("NO_CONFIG")?;
    let fresh = || {
        market::Entity::find_by_id(fiat)
            .filter(
                Expr::col(market::Column::Updated).gte(storage::from_now(-i64::from(config.ttl))),
            )
            .exists(&app.db)
    };
    if config.mode != "auto" || fresh().await? {
        return Ok(());
    }
    refresh(app, fiat, config.ttl).await?;
    // Another scanner or the pricing worker may own the refresh lease.
    // Wait briefly for its commit before treating this currency as unavailable.
    for delay in [0, 50, 100, 200, 400, 800, 1600] {
        tokio::time::sleep(Duration::from_millis(delay)).await;
        if fresh().await? {
            return Ok(());
        }
    }
    anyhow::bail!("RATE_UNAVAILABLE")
}

/// Last known rate of a pair.
pub struct Saved {
    pub rate: BigDecimal,
    pub source: String,
    pub stale: bool,
}

/// Read a rate without asking the feed, so a ledger transaction can use it.
pub async fn saved(db: &impl ConnectionTrait, fiat: &str, coin: &str) -> Result<Option<Saved>> {
    let config = config::Entity::find_by_id(true)
        .one(db)
        .await?
        .context("NO_CONFIG")?;
    let known = |rate, source, stale| {
        Ok(Some(Saved {
            rate,
            source,
            stale,
        }))
    };
    if fiat == coin {
        return known(1.into(), config.mode, false);
    }
    let pair = (config.mode.clone(), fiat.to_owned(), coin.to_owned());
    if let Some(fixed) = fixed::Entity::find_by_id(pair).one(db).await? {
        return known(fixed.rate, "fixed".into(), false);
    }
    if config.mode != "auto" {
        return Ok(None);
    }
    // Read one price inside the document, and let the database clock decide its age.
    let market = market::Entity::find_by_id(fiat)
        .select_only()
        .column_as(
            Expr::col(market::Column::Prices).cast_json_field(coin),
            "rate",
        )
        .column_as(
            Expr::col(market::Column::Updated).lt(storage::from_now(-i64::from(config.ttl))),
            "stale",
        )
        .into_tuple::<(Option<String>, bool)>()
        .one(db)
        .await?;
    match market {
        Some((Some(rate), stale)) => known(rate.parse()?, config.mode, stale),
        _ => Ok(None),
    }
}

pub async fn price(app: &App, fiat: &str, coin: &str, require_fresh: bool) -> Result<Saved> {
    if let Some(latest) = saved(&app.db, fiat, coin).await? {
        if !latest.stale {
            return Ok(latest);
        }
        if !require_fresh {
            crate::jobs::enqueue(&app.db, "pricing", None, fiat).await?;
            return Ok(latest);
        }
    }
    refresh_stale(app, fiat).await.context("RATE_UNAVAILABLE")?;
    saved(&app.db, fiat, coin)
        .await?
        .filter(|price| !price.stale)
        .context("RATE_UNAVAILABLE")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_feed_defaults_to_currency_api() {
        let expected =
            "https://cdn.jsdelivr.net/npm/@fawazahmed0/currency-api@latest/v1/currencies/vnd.json";
        assert_eq!(rate_url(None, "vnd"), expected);
        assert_eq!(rate_url(Some(""), "vnd"), expected);
        assert_eq!(
            rate_url(Some("https://example.org/rates/"), "vnd"),
            "https://example.org/rates/vnd.json"
        );
    }

    #[test]
    fn currency_api_rates_preserve_small_quotes_and_token_variants() -> Result<()> {
        let feed = json!({
            "date": "2026-12-25",
            "vnd": {
                "btc": 7.7871555e-10,
                "eth": 1.25e-8,
                "usd": 0.00003862,
                "dai": 0.00003861,
                "usdt": 0.000038631376,
                "usdc": "0.00003861712"
            }
        });
        let rates = parse_rates(&feed, "vnd")?;
        assert_eq!(rates["BTC"], "0.00000000077871555");
        assert_eq!(rates["WBTC"], "0.00000000077871555");
        assert_eq!(rates["cbBTC"], "0.00000000077871555");
        assert_eq!(rates["WETH"], "0.0000000125");
        assert_eq!(rates["USDT0"], "0.000038631376");
        assert_eq!(rates["USDC.e"], "0.00003861712");
        assert_eq!(rates["USDS"], "0.00003861");
        assert_eq!(rates["FDUSD"], "0.00003862");
        assert_eq!(rates["PYUSD"], "0.00003862");
        assert_eq!(code("cbbtc")?, "cbBTC");
        assert!(parse_rates(&feed, "usd").is_err());
        Ok(())
    }

    #[test]
    fn ledger_value_floors_at_48_decimal_places() {
        let unit = BigDecimal::new(1.into(), 48);
        for amount in [2.into(), "1e77".parse().unwrap()] {
            let rate = BigDecimal::from(3);
            let value = ledger_value(&amount, &rate);
            assert!(&value * &rate <= amount);
            assert!((value + &unit) * &rate > amount);
        }
        let rate = "0.125".parse().unwrap();
        assert_eq!(ledger_value(&1.into(), &rate), 8);
    }
}
