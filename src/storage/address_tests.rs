use super::{
    bytes::Bytes32,
    entity::{quote_history, transfers},
};
use crate::{
    blockchain::{
        decoder::{Direction, Movement},
        ingestion::{self, Matched},
        receiver_filter::{BatchFilter, Destinations},
    },
    bootstrap::context,
    client_ip::ClientIp,
    hosted, limits,
};
use alloy::primitives::{Address, B256, U256};
use anyhow::{Result, ensure};
use sea_orm::{ConnectionTrait, Database, EntityTrait, TransactionTrait};
use serde_json::json;

#[tokio::test]
#[ignore = "requires the isolated pnpm test:local environment"]
async fn issuance_and_renewal() -> Result<()> {
    ensure!(std::env::var("RILLPAY_TEST_INSTANCE")? == "1");
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    let admin = Database::connect(url.as_str()).await?;
    admin
        .execute_unprepared("CREATE DATABASE address_tests")
        .await?;
    url.set_path("/address_tests");
    let db = Database::connect(url.as_str()).await?;
    super::create_schema(&db).await?;
    let app = context::build(db.clone()).await?;
    db.execute_unprepared(
        "UPDATE config SET mode = 'auto';
         UPDATE assets SET enabled = true WHERE id = '8453-ETH';
         INSERT INTO market(fiat,prices,updated) VALUES ('USD','{\"ETH\":\"2\"}',now());
         INSERT INTO orders(id,application_id,reference,token,kind,fiat,amount,tolerance,mixed,deposit_precision) VALUES
            ('pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za','default','pay','pay','payment','USD',100,0,true,NULL),
            ('dep','default','dep','dep','deposit','ETH',0,0,false,2);",
    )
    .await?;
    let ip = ClientIp("2001:db8:10::1".parse()?);
    assert!(hosted::find(&app, "dep").await.is_err());
    let deposit = super::entity::orders::Entity::find_by_id("dep")
        .one(&db)
        .await?
        .unwrap();
    let issue = async |token: &str, slot: i32| {
        if token == "dep" {
            return hosted::details(
                &app,
                deposit.clone(),
                &json!({"asset":"1-ETH","slot":slot}),
                Some(ip),
            )
            .await;
        }
        hosted::checkout(&app, token, &json!({"asset":"1-ETH","slot":slot}), ip).await
    };
    assert_eq!(
        issue("pay", 2).await.unwrap_err().to_string(),
        "INVALID_SLOT"
    );
    let initial = issue("pay", 1).await?;
    assert!(crate::field(&initial["quote"], "id")?.starts_with("qte_"));
    let (a, b) = tokio::try_join!(issue("pay", 2), issue("pay", 2))?;
    assert_eq!(a["quote"], b["quote"]);
    assert_eq!(a["slots"].as_array().unwrap().len(), 2);
    assert_eq!(
        issue("pay", 3).await.unwrap_err().to_string(),
        "TOO_MANY_ADDRESSES"
    );
    db.execute_unprepared("UPDATE receivers SET created=now()-interval '10 minutes' WHERE slot=2")
        .await?;
    let accept = async |on: bool| {
        db.execute_unprepared(&format!(
            "UPDATE rpc_networks SET accepting={on} WHERE chain=1"
        ))
        .await
    };
    // A paused network shows its issued addresses but adds no new one.
    accept(false).await?;
    assert_eq!(issue("pay", 1).await?["quote"], initial["quote"]);
    assert_eq!(
        issue("pay", 3).await.unwrap_err().to_string(),
        "ASSET_DISABLED"
    );
    accept(true).await?;
    let third = issue("pay", 3).await?;
    assert_eq!(third["slots"].as_array().unwrap().len(), 3);
    assert_eq!(
        issue("pay", 4).await.unwrap_err().to_string(),
        "ADDRESS_LIMIT"
    );

    db.execute_unprepared(
        "UPDATE quotes SET locked_until=now()-interval '1 minute', accept_until=now()+interval '59 minutes';
         UPDATE market SET prices='{\"ETH\":\"4\"}';"
    ).await?;
    assert_eq!(issue("pay", 1).await?["quote"]["expired"], true);
    let refresh = json!({"asset":"1-ETH","refresh_quote":true});
    accept(false).await?;
    assert_eq!(issue("pay", 1).await?["quote"]["expired"], true);
    let renewal = hosted::checkout(&app, "pay", &refresh, ip).await;
    assert_eq!(renewal.unwrap_err().to_string(), "ASSET_DISABLED");
    accept(true).await?;
    let (a, b) = tokio::try_join!(
        hosted::checkout(&app, "pay", &refresh, ip),
        hosted::checkout(&app, "pay", &refresh, ip)
    )?;
    assert_eq!(a["quote"], b["quote"]);
    assert_eq!(a["quote"]["address"], initial["quote"]["address"]);
    assert_eq!(a["quote"]["id"], initial["quote"]["id"]);
    assert_eq!(a["quote"]["rate"], "4");
    assert_eq!(issue("pay", 3).await?["quote"]["rate"], "4");
    let history = quote_history::Entity::find().all(&db).await?;
    assert_eq!(history.len(), 3);
    let changed = history[0].replaced_at.timestamp();
    let tx = db.begin().await?;
    // Base receives the asset directly without an explicit Base quote.
    for (n, chain, time, rate) in [
        (1, 1, changed - 1, 2),
        (2, 1, changed + 1, 4),
        (3, 8453, changed - 1, 2),
        (4, 8453, changed + 1, 4),
    ] {
        let hash = B256::repeat_byte(n);
        let incoming = Matched {
            order: "pay_3Rx7Km9Nq2Vb5Lc8Yw4Ht6Za".into(),
            movement: Movement {
                address: a["quote"]["address"].as_str().unwrap().parse()?,
                contract: Address::ZERO,
                units: U256::from(10_000_000_000_000_000_000u64),
                tx: hash,
                idx: 0,
                direction: Direction::Incoming,
                position: 0,
            },
        };
        assert!(!ingestion::apply(&tx, chain, i64::MAX, time, &[incoming]).await?);
        let saved = transfers::Entity::find_by_id((chain, Bytes32(hash), 0))
            .one(&tx)
            .await?
            .unwrap();
        assert_eq!(saved.rate, rate);
    }
    tx.rollback().await?;

    // The signed address endpoint renews an expired price on the same slot.
    db.execute_unprepared(
        "UPDATE quotes SET locked_until=now()-interval '2 hours', accept_until=now()-interval '1 hour';
         UPDATE market SET prices='{\"ETH\":\"5\"}';"
    ).await?;
    let order = hosted::find(&app, "pay").await?;
    let renewed =
        hosted::address(&app, &order, &json!({"chain_id": 1,"token":"ETH","slot":3})).await?;
    let renewed = json!(renewed);
    assert_eq!(renewed["address"], third["quote"]["address"]);
    assert_eq!(renewed["rate"], "5");

    // Headless clients share a /64 within one application. Hosted customers have their own window.
    let reported = format!("reported:{}:{}", deposit.application_id, ip.network());
    for _ in 0..30 {
        limits::addresses(&app, &deposit.application_id, Some(&reported), true).await?;
    }
    let mut request = json!({"chain_id":1,"token":"ETH","client_ip":"2001:db8:10::2","slot":1});
    hosted::address(&app, &deposit, &request).await?;
    request["slot"] = json!(2);
    let blocked = hosted::address(&app, &deposit, &request)
        .await
        .err()
        .unwrap();
    assert_eq!(
        blocked.downcast_ref::<limits::Limited>().unwrap().code,
        "TOO_MANY_ADDRESSES"
    );

    for slot in 1..=10 {
        if slot > 2 {
            db.execute_unprepared(
                "UPDATE receivers SET created=created-interval '11 minutes' WHERE order_id='dep'",
            )
            .await?;
        }
        if matches!(slot, 5 | 8) {
            let error = issue("dep", slot).await.unwrap_err();
            assert!(error.downcast_ref::<limits::Limited>().unwrap().seconds > 80000);
            db.execute_unprepared(
                "UPDATE receivers SET created=created-interval '1 day' WHERE order_id='dep'",
            )
            .await?;
        }
        issue("dep", slot).await?;
    }
    assert_eq!(
        issue("dep", 11).await.unwrap_err().to_string(),
        "ADDRESS_LIMIT"
    );
    assert_eq!(issue("dep", 1).await?["address_limit"], 10);

    // Exactly eleven additional addresses were created, including the concurrent pair.
    for _ in 11..30 {
        limits::addresses(&app, "other", Some(&ip.network()), true).await?;
    }
    let peer = ClientIp("2001:db8:10::2".parse()?);
    assert!(
        limits::addresses(&app, "other", Some(&peer.network()), true)
            .await
            .is_err()
    );
    for _ in 19..120 {
        limits::addresses(&app, "other", None, true).await?;
    }
    assert!(limits::addresses(&app, "other", None, true).await.is_err());
    // A custom token with a matching symbol must not be offered after the
    // account selected a preset. Equivalent presets on other chains remain valid.
    db.execute_unprepared(
        "INSERT INTO assets(id,chain,symbol,contract,decimals,enabled,min_deposit)
        VALUES ('custom-eth',1,'ETH',decode(repeat('33',20),'hex'),18,true,0);
        UPDATE orders SET selected='1-ETH' WHERE id='dep'",
    )
    .await?;
    let current = super::entity::orders::Entity::find_by_id("dep")
        .one(&db)
        .await?
        .unwrap();
    let options = hosted::options(&app, &current).await?;
    assert!(options.iter().any(|a| a.id == "8453-ETH"));
    assert!(options.iter().all(|a| a.id != "custom-eth"));
    let custom = json!({"chain_id":1, "token":"ETH", "contract":Address::repeat_byte(0x33)});
    assert_eq!(
        hosted::address(&app, &current, &custom)
            .await
            .err()
            .unwrap()
            .to_string(),
        "ASSET_DISABLED"
    );
    check_receiver_filter(
        &app,
        &admin,
        initial["quote"]["address"].as_str().unwrap().parse()?,
    )
    .await?;
    Ok(())
}

async fn check_receiver_filter(
    app: &crate::App,
    empty_db: &sea_orm::DatabaseConnection,
    existing: Address,
) -> Result<()> {
    let db = &app.db;
    let movement = |address| Movement {
        address,
        contract: Address::ZERO,
        units: U256::from(1),
        tx: B256::ZERO,
        idx: -1,
        direction: Direction::Incoming,
        position: 0,
    };
    let mut events = (1..=200)
        .map(|n| movement(Address::repeat_byte(n)))
        .collect::<Vec<_>>();
    events.push(movement(existing));
    app.receiver_filter
        .retain(db, &BatchFilter::new(), &mut events)
        .await;
    assert!(events.len() < 10);
    assert_eq!(events.last().unwrap().address, existing);

    // An earlier insert can become visible AFTER a newer one on a different connection.
    db.execute_unprepared(
        "INSERT INTO orders(id,application_id,reference,token,kind,fiat,amount,tolerance,mixed)
         VALUES ('filter','default','filter','filter','payment','USD',10,0,true)",
    )
    .await?;
    let first = db.begin().await?;
    first
        .execute_unprepared(
            "INSERT INTO receivers(address,salt,order_id,slot)
         VALUES (decode(repeat('11',20),'hex'),decode(repeat('11',32),'hex'),'filter',1)",
        )
        .await?;
    db.execute_unprepared(
        "INSERT INTO receivers(address,salt,order_id,slot)
         VALUES (decode(repeat('22',20),'hex'),decode(repeat('22',32),'hex'),'filter',2)",
    )
    .await?;
    let mut newer = vec![movement(Address::repeat_byte(0x22))];
    let batch = BatchFilter::new();
    app.receiver_filter.retain(db, &batch, &mut newer).await;
    assert!(matches!(batch.get(), Some(Some(_))));
    assert_eq!(newer.len(), 1);
    let pending_batch = BatchFilter::new();
    let mut pending = vec![movement(Address::repeat_byte(0x11))];
    app.receiver_filter
        .retain(db, &pending_batch, &mut pending)
        .await;
    let preview = pending_batch.get().and_then(Option::as_ref).unwrap();
    let destinations = [preview.destinations.as_ref()];
    assert!(!Destinations::changed(db, &destinations).await?);
    // A destination that missed the initial receiver lookup must still
    // invalidate the preview when its earlier transaction commits.
    first.commit().await?;
    assert!(Destinations::changed(db, &destinations).await?);
    let mut both = vec![movement(Address::repeat_byte(0x11)), newer.remove(0)];
    // A failed refresh must pass the entire batch through, even addresses
    // definitely absent from the old snapshot. The next batch must retry.
    let mut unfiltered = (1..=200)
        .map(|n| movement(Address::repeat_byte(n)))
        .collect::<Vec<_>>();
    app.receiver_filter
        .retain(empty_db, &BatchFilter::new(), &mut unfiltered)
        .await;
    assert_eq!(unfiltered.len(), 200);
    let batch = BatchFilter::new();
    app.receiver_filter.retain(db, &batch, &mut both).await;
    assert!(matches!(batch.get(), Some(Some(_))));
    assert_eq!(ingestion::match_batch(db, 1, &both).await?.len(), 2);
    Ok(())
}
