#[cfg(test)]
mod access_tests;
#[cfg(test)]
mod address_tests;
pub mod bytes;
pub mod entity;
#[cfg(test)]
mod event_tests;
mod migration;
#[cfg(test)]
mod rpc_tests;
use crate::{field, networks};
use anyhow::{Result, ensure};
use bytes::Address;
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection, TransactionTrait};
use sea_orm_migration::MigratorTrait;
use std::time::Duration;

/// Database time plus `seconds`. Leases and retries never trust a worker's own clock.
pub fn from_now(seconds: i64) -> Expr {
    Expr::cust_with_values("now() + $1 * interval '1 second'", [seconds])
}
use entity::{applications, assets, config, rates};
use sea_orm::{
    EntityTrait, Set,
    sea_query::{Expr, ExprTrait, OnConflict, Query},
};

pub async fn connect() -> Result<DatabaseConnection> {
    let url = std::env::var("DATABASE_URL")?;
    let mut target = url::Url::parse(&url)?;
    if std::env::var_os("RILLPAY_LOCAL_CLUSTER").is_some() {
        // Only the project-private Postgres cluster permits automatic database creation.
        let mut options = ConnectOptions::new(&url);
        options.max_connections(1);
        let bootstrap = Database::connect(options).await?;
        // A session lock on the single bootstrap connection also covers CREATE DATABASE.
        bootstrap
            .execute_unprepared("SELECT pg_advisory_lock(17290, 0)")
            .await?;
        let existing = Query::select()
            .column("datname")
            .from("pg_database")
            .and_where(Expr::col("datname").eq("rillpay"))
            .to_owned();
        if bootstrap.query_one(&existing).await?.is_none() {
            bootstrap
                .execute_unprepared("CREATE DATABASE rillpay")
                .await?;
        }
        target.set_path("/rillpay");
        bootstrap.close().await?;
    }
    let mut options = ConnectOptions::new(target.to_string());
    options
        .max_connections(24)
        .min_connections(2)
        .acquire_timeout(Duration::from_secs(3))
        .sqlx_logging(false);
    let db = Database::connect(options).await?;
    create_schema(&db).await?;
    Ok(db)
}

// The transaction makes schema creation atomic across concurrent role startups.
async fn create_schema(db: &DatabaseConnection) -> Result<()> {
    let tx = db.begin().await?;
    tx.execute_unprepared("SELECT pg_advisory_xact_lock(17290, 1)")
        .await?;
    migration::Migrator::up(&tx, None).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn init(db: &DatabaseConnection, networks: &networks::Networks) -> Result<()> {
    let tx = db.begin().await?;
    let inserted = config::Entity::insert(config::ActiveModel {
        id: Set(true),
        ..Default::default()
    })
    .on_conflict(OnConflict::new().do_nothing().to_owned())
    .exec_without_returning(&tx)
    .await?;
    sync_assets(&tx, networks).await?;
    crate::blockchain::pool::seed(&tx).await?;
    crate::blockchain::pool::register(&tx, networks).await?;
    crate::blockchain::confirmations::seed(&tx).await?;
    if inserted == 0 {
        tx.commit().await?;
        return Ok(());
    }
    applications::Entity::insert(applications::ActiveModel {
        id: Set(crate::shared::DEFAULT_APPLICATION.into()),
        name: Set("Default Application".into()),
        ..Default::default()
    })
    .exec(&tx)
    .await?;
    if networks.live {
        // Example prices must never value a real payment.
        tx.commit().await?;
        return Ok(());
    }
    let mut fixed = Vec::new();
    for (fiat, coin, rate) in [
        ("USD", "ETH", "0.0004"),
        ("CNY", "ETH", "0.000055"),
        ("CNY", "USDT", "0.14"),
        ("CNY", "USDC", "0.14"),
        ("EUR", "ETH", "0.00045"),
        ("EUR", "USDC", "1.1"),
    ] {
        fixed.push(rates::ActiveModel {
            mode: Set("fixed".into()),
            fiat: Set(fiat.into()),
            coin: Set(coin.into()),
            rate: Set(rate.parse()?),
        });
    }
    for (coin, usd) in [
        ("BNB", "0.002"),
        ("POL", "4"),
        ("AVAX", "0.05"),
        ("DAI", "1"),
        ("USDS", "1"),
        ("USDT0", "1"),
        ("USDC.e", "1"),
        ("FDUSD", "1"),
        ("PYUSD", "1"),
        ("XPL", "40"),
        ("WETH", "0.0004"),
        ("WBTC", "0.00001"),
        ("cbBTC", "0.00001"),
        ("CRO", "10"),
        ("XDAI", "1"),
        ("MON", "50"),
        ("S", "5"),
        ("OKB", "0.01"),
        ("SEI", "4"),
        ("MNT", "0.8"),
        ("CELO", "2"),
        ("BERA", "0.5"),
    ] {
        let base = usd.parse::<bigdecimal::BigDecimal>()?;
        for (fiat, factor) in [("USD", "1"), ("EUR", "1.1"), ("CNY", "0.14")] {
            fixed.push(rates::ActiveModel {
                mode: Set("fixed".into()),
                fiat: Set(fiat.into()),
                coin: Set(coin.into()),
                rate: Set(&base * factor.parse::<bigdecimal::BigDecimal>()?),
            });
        }
    }
    rates::Entity::insert_many(fixed)
        .exec_without_returning(&tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

// Reconcile previously offline presets without changing enablement or restoring archived rows.
pub(crate) async fn sync_assets(
    db: &impl ConnectionTrait,
    networks: &networks::Networks,
) -> Result<()> {
    use sea_orm::{ColumnTrait, QueryFilter};
    #[derive(serde::Deserialize)]
    struct Catalog {
        assets: Vec<Asset>,
    }
    #[derive(serde::Deserialize)]
    struct Asset {
        chain_id: i32,
        symbol: String,
        contract: Option<alloy::primitives::Address>,
        decimals: i32,
        enabled_by_default: bool,
        min_deposit: String,
    }
    let catalog: Catalog = serde_json::from_str(include_str!("../../resources/asset-seeds.json"))?;
    let mut records = Vec::new();
    for asset in catalog.assets {
        let chain = asset.chain_id;
        let id = format!("{chain}-{}", asset.symbol);
        let contract = match asset.contract {
            Some(canonical) if networks.live => {
                // A database from Anvil lists test tokens, which are worthless addresses here.
                let foreign = assets::Entity::find_by_id(&id)
                    .filter(assets::Column::Contract.ne(Address(canonical)))
                    .one(db)
                    .await?;
                ensure!(
                    foreign.is_none(),
                    "This database belongs to test networks. Use a new database"
                );
                Address(canonical)
            }
            Some(_) => {
                let deployment = &networks.get(chain)?.deployment;
                field(&deployment["tokens"], &asset.symbol)?.parse()?
            }
            None => Address(alloy::primitives::Address::ZERO),
        };
        records.push(assets::ActiveModel {
            id: Set(id),
            chain: Set(chain),
            symbol: Set(asset.symbol),
            contract: Set(contract),
            decimals: Set(asset.decimals),
            enabled: Set(asset.enabled_by_default),
            archived: Set(false),
            min_deposit: Set(asset.min_deposit.parse()?),
        });
    }
    assets::Entity::insert_many(records)
        .on_conflict(OnConflict::new().do_nothing().to_owned())
        .exec_without_returning(db)
        .await?;
    Ok(())
}
