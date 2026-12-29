use super::entity::{
    applications, assets, deposit_credits, domain_events, jobs as job_rows, orders, outbox, quotes,
    receiver_networks, receiver_observations, sweep_postings, transfers,
};
use crate::{
    blockchain::{
        decoder::{Direction, Movement},
        ingestion::{self, Matched},
    },
    bootstrap::context,
    events::dispatcher,
    jobs::{self, Consumer, ResultState, streams},
    ledger::{minimums, review},
    payments::history,
    webhooks,
};
use alloy::primitives::{Address, B256, U256};
use anyhow::{Context, Result, ensure};
use axum::{Router, body::Bytes, http::HeaderMap, routing::post};
use base64::{Engine, engine::general_purpose::STANDARD};
use sea_orm::{
    ColumnTrait, ConnectionTrait, Database, DatabaseConnection, EntityTrait, PaginatorTrait,
    QueryFilter, QuerySelect, Set, TransactionTrait,
};
use serde_json::json;

fn movement(direction: Direction) -> Matched {
    Matched {
        order: "order".into(),
        movement: Movement {
            address: Address::ZERO,
            contract: Address::ZERO,
            units: U256::from(10),
            tx: B256::repeat_byte(if direction == Direction::Incoming {
                1
            } else {
                2
            }),
            idx: 0,
            direction,
            position: 0,
        },
    }
}

async fn pay(db: &DatabaseConnection, chain: i32) -> Result<()> {
    let tx = db.begin().await?;
    ingestion::apply(&tx, chain, 1, 100, &[movement(Direction::Incoming)]).await?;
    tx.commit().await?;
    Ok(())
}

// scripts/local supplies a disposable PostgreSQL cluster and Redis instance.
#[tokio::test]
#[ignore = "requires the isolated pnpm test:local environment"]
async fn recovery() -> Result<()> {
    ensure!(std::env::var("RILLPAY_TEST_INSTANCE")? == "1");
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    let admin = Database::connect(url.as_str()).await?;
    admin
        .execute_unprepared("CREATE DATABASE event_tests")
        .await?;
    url.set_path("/event_tests");
    let db = Database::connect(url.as_str()).await?;
    tokio::try_join!(super::create_schema(&db), super::create_schema(&db))?;
    db.execute_unprepared(
        "INSERT INTO applications(id,name) VALUES ('test-app','test');
         INSERT INTO jobs(consumer,task_key,attempts) VALUES ('webhooks','pending',11);",
    )
    .await?;
    let worker = Consumer::Webhooks;
    let original = jobs::claim(&db, worker, None)
        .await?
        .context("pending hook")?;
    assert!(jobs::claim(&db, worker, None).await?.is_none());
    db.execute_unprepared("UPDATE jobs SET lease_until=now() WHERE state='running'")
        .await?;
    let next = jobs::claim(&db, worker, None)
        .await?
        .context("recovered hook")?;
    assert!(next.version > original.version);
    jobs::finish(&db, worker, &original, ResultState::Success(Some(200))).await?;
    jobs::finish(
        &db,
        worker,
        &next,
        ResultState::Failure("HTTP_ERROR", Some(500)),
    )
    .await?;
    let failed = job_rows::Entity::find()
        .filter(job_rows::Column::TaskKey.eq("pending"))
        .one(&db)
        .await?
        .context("failed hook")?;
    assert_eq!((failed.state.as_str(), failed.attempts), ("dead", 12));

    db.execute_unprepared(
        "INSERT INTO config(id,mode) VALUES (true,'auto');
         INSERT INTO market(fiat,prices,updated) VALUES ('USD','{\"TEST\":\"1\"}',now());
         INSERT INTO assets(id,chain,symbol,contract,decimals,enabled,min_deposit)
            SELECT 'asset-'||n,n,'TEST',decode(repeat('00',20),'hex'),0,true,1000 FROM generate_series(1,2) n;
         INSERT INTO orders(id,application_id,reference,token,kind,fiat,amount,tolerance,mixed)
            VALUES ('order','test-app','ref','token','payment','USD',10,0,true);
         INSERT INTO receivers(address,salt,order_id,slot)
            VALUES (decode(repeat('00',20),'hex'),decode(repeat('02',32),'hex'),'order',1);
         INSERT INTO quotes(id,order_id,asset,address,rate,source)
            SELECT 'quote-'||n,'order','asset-'||n,decode(repeat('00',20),'hex'),1,'fixed'
            FROM generate_series(1,2) n;"
    ).await?;
    // Chain 1 has a recorded head and a clock behind PostgreSQL. Chain 2 was offline.
    for (chain, issued) in [(1, 101), (2, 100)] {
        quotes::Entity::update(quotes::ActiveModel {
            id: Set(format!("quote-{chain}")),
            issued: Set(chrono::DateTime::from_timestamp(issued, 0)
                .unwrap()
                .fixed_offset()),
            ..Default::default()
        })
        .exec(&db)
        .await?;
    }
    receiver_networks::Entity::insert(receiver_networks::ActiveModel {
        address: Set(super::bytes::Address(Address::ZERO)),
        chain: Set(1),
        height: Set(Some(0)),
    })
    .exec_without_returning(&db)
    .await?;
    for (chain, height, time, review) in [
        (1, 0, 102, true),
        (1, 1, 100, false),
        (2, 1, 99, true),
        (2, 1, 100, false),
    ] {
        let tx = db.begin().await?;
        let matched = movement(Direction::Incoming);
        assert_eq!(
            ingestion::apply(&tx, chain, height, time, &[matched]).await?,
            review
        );
        tx.rollback().await?;
    }
    assert_eq!(domain_events::Entity::find().count(&db).await?, 0);
    db.execute_unprepared("UPDATE assets SET min_deposit=10")
        .await?;
    // After both the checkout deadline and quote grace period, use the current
    // rate and emit payment.paid exactly once, even on a scanner retry.
    let tx = db.begin().await?;
    tx.execute_unprepared(
        "UPDATE orders SET expires_at=to_timestamp(100) WHERE id='order';
         UPDATE quotes SET rate=2, source='auto', locked_until=to_timestamp(99),
            accept_until=to_timestamp(100)",
    )
    .await?;
    for _ in 0..2 {
        assert!(!ingestion::apply(&tx, 1, 1, 101, &[movement(Direction::Incoming)]).await?);
    }
    let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    assert_eq!(saved.paid, 10);
    assert_eq!(saved.status, "paid");
    assert_eq!(
        quotes::Entity::find_by_id("quote-1")
            .one(&tx)
            .await?
            .unwrap()
            .balance,
        10
    );
    let page = history::page(&tx, &saved, None).await?;
    assert_eq!(page.transactions.len(), 1);
    assert!(
        page.transactions
            .iter()
            .all(|t| t.status == "confirmed" && !t.accumulating)
    );
    assert_eq!(
        domain_events::Entity::find()
            .filter(domain_events::Column::Kind.eq("payment.paid"))
            .count(&tx)
            .await?,
        1
    );
    tx.rollback().await?;
    check_sweep_batches(&db).await?;
    check_settlement(&db).await?;
    // An application's explicit close still stops subsequent transfers.
    let tx = db.begin().await?;
    crate::payments::orders::close(&tx, "test-app", "order").await?;
    let after_close = chrono::Utc::now().timestamp() + 1;
    assert!(ingestion::apply(&tx, 1, 1, after_close, &[movement(Direction::Incoming)]).await?);
    let mut earlier = movement(Direction::Incoming);
    earlier.movement.tx = B256::repeat_byte(77);
    assert!(ingestion::apply(&tx, 1, 1, after_close - 5, &[earlier]).await?);
    let closed = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    let recent = serde_json::to_value(history::page(&tx, &closed, None).await?)?;
    assert_eq!(recent["transactions"][0]["reason"], "late");
    assert_eq!(
        domain_events::Entity::find()
            .filter(domain_events::Column::Kind.eq("payment.paid"))
            .count(&tx)
            .await?,
        0
    );
    assert_eq!(closed.status, "closed");
    assert_eq!(closed.paid, 0);
    // A late transfer already increased the sweep balance. Approval only
    // releases its value, even if the scanner later sees the same log.
    let mut request =
        json!({"id":"order","chain":1,"tx":B256::repeat_byte(1),"idx":0,"decision":"confirm"});
    let preview = tx.begin().await?;
    request["preview"] = review::resolve(&preview, "test-app", "owner", &request, true).await?;
    preview.rollback().await?;
    assert_eq!(request["preview"]["outcome"], "payment.paid");
    review::resolve(&tx, "test-app", "owner", &request, false).await?;
    assert!(
        review::resolve(&tx, "test-app", "owner", &request, false)
            .await
            .is_err()
    );
    assert!(!ingestion::apply(&tx, 1, 1, after_close, &[movement(Direction::Incoming)]).await?);
    let paid = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    assert_eq!(paid.paid, 10);
    assert_eq!(paid.status, "paid");
    assert_eq!(
        quotes::Entity::find_by_id("quote-1")
            .one(&tx)
            .await?
            .unwrap()
            .balance,
        20
    );
    assert_eq!(
        domain_events::Entity::find()
            .filter(domain_events::Column::Kind.eq("payment.paid"))
            .count(&tx)
            .await?,
        1
    );
    assert_eq!(history::page(&tx, &paid, None).await?.transactions.len(), 2);
    let mut later = movement(Direction::Incoming);
    later.movement.tx = B256::repeat_byte(78);
    assert!(ingestion::apply(&tx, 1, 2, after_close + 1, &[later]).await?);
    tx.rollback().await?;
    // Three addresses receiving one each cannot pay a three-unit order.
    let tx = db.begin().await?;
    tx.execute_unprepared(
        "UPDATE orders SET amount=3;
         UPDATE assets SET min_deposit=2;
         INSERT INTO receivers(address,salt,order_id,slot)
           SELECT decode(repeat('0'||n,20),'hex'),decode(repeat('0'||(n+2),32),'hex'),'order',n FROM generate_series(2,3) n;
         INSERT INTO quotes(id,order_id,asset,address,rate,source,issued)
           SELECT 'slot-'||slot,'order','asset-1',address,1,'fixed',to_timestamp(99) FROM receivers WHERE slot>1;"
    ).await?;
    for (n, address, expected) in [(1, 0, 0), (2, 2, 0), (3, 3, 0), (4, 0, 2), (5, 0, 3)] {
        let mut incoming = movement(Direction::Incoming);
        incoming.movement.address = Address::repeat_byte(address);
        incoming.movement.tx = B256::repeat_byte(n);
        incoming.movement.units = U256::from(1);
        ingestion::apply(&tx, 1, 1, 100, &[incoming]).await?;
        let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
        assert_eq!(saved.paid, expected);
        assert_eq!(saved.status, if expected == 3 { "paid" } else { "open" });
    }
    let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    let history = history::page(&tx, &saved, None).await?;
    assert_eq!(
        history
            .transactions
            .iter()
            .filter(|t| t.accumulating)
            .count(),
        2
    );
    tx.rollback().await?;
    // Two logs with one transaction hash can complete one payment. A
    // duplicate lookup and an unregistered token must not inflate the total.
    let tx = db.begin().await?;
    let mut first = movement(Direction::Incoming).movement;
    first.units = U256::from(5);
    let mut second = first.clone();
    second.idx = 1;
    let mut unknown = first.clone();
    unknown.idx = 2;
    unknown.contract = Address::repeat_byte(42);
    let matches = ingestion::match_batch(&tx, 1, &[first, second, unknown.clone()]).await?;
    assert_eq!(matches.len(), 2);
    for _ in 0..2 {
        assert!(!ingestion::apply(&tx, 1, 1, 100, &matches).await?);
    }
    // Even if an unregistered token reaches ledger::post directly, ignore it.
    assert!(
        !ingestion::apply(
            &tx,
            1,
            1,
            100,
            &[Matched {
                movement: unknown,
                order: "order".into(),
            }],
        )
        .await?
    );
    let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    assert_eq!(saved.status, "paid");
    assert_eq!(saved.paid, 10);
    assert_eq!(receiver_observations::Entity::find().count(&tx).await?, 0);
    tx.rollback().await?;
    // Two slots on the same chain hold independent balances, including when
    // the operator lowers the token minimum and when a later transfer crosses it.
    let tx = db.begin().await?;
    tx.execute_unprepared(
        "UPDATE orders SET kind='deposit',amount=0,deposit_precision=2 WHERE id='order';
         UPDATE assets SET min_deposit=20;
         INSERT INTO receivers(address,salt,order_id,slot)
            VALUES (decode(repeat('03',20),'hex'),decode(repeat('03',32),'hex'),'order',2);
         INSERT INTO quotes(id,order_id,asset,address,rate,source,issued)
            VALUES ('second','order','asset-1',decode(repeat('03',20),'hex'),1,'fixed',to_timestamp(99));"
    ).await?;
    let mut other = movement(Direction::Incoming);
    other.movement.address = Address::repeat_byte(3);
    other.movement.tx = B256::repeat_byte(3);
    other.movement.units = U256::from(6);
    ingestion::apply(&tx, 1, 1, 100, &[movement(Direction::Incoming)]).await?;
    ingestion::apply(&tx, 1, 1, 100, std::slice::from_ref(&other)).await?;
    lower_minimum(&tx, 10).await?;
    let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    assert_eq!(saved.paid, 16);
    assert_eq!(saved.credited, 10);
    let rows = serde_json::to_value(history::page(&tx, &saved, None).await?)?;
    assert!(rows["transactions"][0]["credit_id"].is_null());
    assert!(rows["transactions"][1]["credit_id"].is_string());
    other.movement.tx = B256::repeat_byte(4);
    other.movement.units = U256::from(4);
    ingestion::apply(&tx, 1, 2, 101, &[other]).await?;
    let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    assert_eq!(saved.credited, 20);
    let rows = serde_json::to_value(history::page(&tx, &saved, None).await?)?;
    let rows = &rows["transactions"];
    assert_eq!(rows[0]["credit_id"], rows[1]["credit_id"]);
    assert_ne!(rows[0]["credit_id"], rows[2]["credit_id"]);
    tx.rollback().await?;
    // A lower token minimum releases pending deposits only once.
    let tx = db.begin().await?;
    tx.execute_unprepared(
        "UPDATE orders SET kind='deposit',amount=0,deposit_precision=2 WHERE id='order';
         UPDATE assets SET min_deposit=15;",
    )
    .await?;
    ingestion::apply(&tx, 1, 1, 100, &[movement(Direction::Incoming)]).await?;
    let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    assert_eq!(saved.paid, 10);
    assert_eq!(saved.credited, 0);
    lower_minimum(&tx, 10).await?;
    lower_minimum(&tx, 1).await?;
    let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    assert_eq!(saved.credited, 10);
    let credits = deposit_credits::Entity::find()
        .filter(deposit_credits::Column::OrderId.eq("order"))
        .count(&tx)
        .await?;
    assert_eq!(credits, 1);
    // Crediting an old balance updates its history row instead of adding one.
    let history = history::page(&tx, &saved, None).await?;
    let history = serde_json::to_value(history)?;
    assert_eq!(history["transactions"].as_array().unwrap().len(), 1);
    assert_eq!(history["transactions"][0]["amount"], "10");
    assert!(crate::field(&history["transactions"][0], "credit_id")?.starts_with("crd_"));
    tx.rollback().await?;
    let tx = db.begin().await?;
    tx.execute_unprepared(
        "UPDATE applications SET deposit_currency='EUR',deposit_precision=3,deposit_convert=true;",
    )
    .await?;
    let request = json!({"kind":"deposit","reference":"customer"});
    let created =
        crate::payments::orders::create(&tx, "https://pay.example", None, "test-app", &request)
            .await?;
    assert!(crate::field(&created, "id")?.starts_with("dep_"));
    tx.execute_unprepared("UPDATE applications SET deposit_currency='USD',deposit_precision=2;")
        .await?;
    let account = orders::Entity::find_by_id(created["id"].as_str().unwrap())
        .one(&tx)
        .await?
        .unwrap();
    assert_eq!(account.fiat, "EUR");
    assert_eq!(account.deposit_precision, Some(3));
    assert!(account.mixed);
    assert_eq!(account.amount, 0);
    for invalid in [
        json!({"kind":"deposit","reference":"other","fiat":"EUR"}),
        json!({"kind":"deposit","reference":"other","amount":"1"}),
        json!({"kind":"deposit","reference":"other","mixed":false}),
    ] {
        assert!(
            crate::payments::orders::create(&tx, "https://pay.example", None, "test-app", &invalid)
                .await
                .is_err()
        );
    }
    tx.rollback().await?;

    // Only groups meeting their own token minimum can contribute to a shared cent.
    let tx = db.begin().await?;
    tx.execute_unprepared(
        "UPDATE orders SET kind='deposit',amount=0,deposit_precision=2;
         UPDATE assets SET decimals=6,min_deposit=0.004;",
    )
    .await?;
    for (n, chain, units, expected) in [
        (1, 1, 1_000_001, "1.00"),
        (2, 2, 3_000, "1.00"),
        (3, 1, 5_000, "1.00"),
        (4, 2, 1_999, "1.01"),
    ] {
        let mut deposit = movement(Direction::Incoming);
        deposit.movement.tx = B256::repeat_byte(n);
        deposit.movement.units = U256::from(units);
        for _ in 0..2 {
            ingestion::apply(&tx, chain, n.into(), 101, std::slice::from_ref(&deposit)).await?;
        }
        let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
        assert_eq!(saved.credited, expected.parse::<bigdecimal::BigDecimal>()?);
        assert!(saved.deposit_remainder < bigdecimal::BigDecimal::new(1.into(), 2));
    }
    let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
    assert_eq!(saved.paid, saved.credited);
    assert_eq!(saved.deposit_remainder, 0);
    assert_eq!(deposit_credits::Entity::find().count(&tx).await?, 2);
    assert_eq!(
        transfers::Entity::find()
            .filter(transfers::Column::CreditId.is_null())
            .count(&tx)
            .await?,
        0
    );
    tx.rollback().await?;

    // An application credits its USD balance while the receipt preserves the USDC transfer.
    let tx = db.begin().await?;
    tx.execute_unprepared(
        r#"UPDATE orders SET kind='deposit',amount=0,deposit_precision=7 WHERE id='order';
           UPDATE assets SET symbol='USDC',decimals=6,min_deposit=1 WHERE id='asset-1';
           UPDATE market SET prices='{"USDC":"1.25"}',updated=now() WHERE fiat='USD';"#,
    )
    .await?;
    let mut deposit = movement(Direction::Incoming);
    deposit.movement.units = U256::from(1_000_001);
    ingestion::apply(&tx, 1, 1, 100, &[deposit]).await?;
    let receipt = domain_events::Entity::find()
        .filter(domain_events::Column::Kind.eq("deposit.credited"))
        .one(&tx)
        .await?
        .context("USD credit for USDC deposit")?
        .payload;
    assert_eq!(receipt["token"], "USDC");
    assert_eq!(receipt["amount"], "1.000001");
    assert_eq!(receipt["currency"], "USD");
    assert_eq!(receipt["value"], "0.8000008");
    let credit: bigdecimal::BigDecimal = receipt["credit"].as_str().unwrap().parse()?;
    assert_eq!(credit, "0.8000008".parse::<bigdecimal::BigDecimal>()?);
    tx.rollback().await?;
    // A converting deposit account values each transfer at the rate on arrival. A
    // payment keeps the rate of its quote, which is 1 here.
    for (kind, values, paid) in [("deposit", [10, 5], 15), ("payment", [20, 20], 40)] {
        let tx = db.begin().await?;
        if kind == "deposit" {
            tx.execute_unprepared(
                "UPDATE orders SET kind='deposit',amount=0,deposit_precision=2;
                 UPDATE assets SET min_deposit=50;",
            )
            .await?;
        } else {
            tx.execute_unprepared("UPDATE orders SET amount=1000")
                .await?;
        }
        for (n, rate, value) in [(4, 2, values[0]), (5, 4, values[1])] {
            tx.execute_unprepared(&format!(
                "UPDATE market SET prices='{{\"TEST\":\"{rate}\"}}',updated=now() WHERE fiat='USD'"
            ))
            .await?;
            let mut arrival = movement(Direction::Incoming);
            arrival.movement.tx = B256::repeat_byte(n);
            arrival.movement.units = U256::from(20);
            let height = i64::from(n);
            ingestion::apply(&tx, 1, height, 100 + height, &[arrival]).await?;
            let key = (1, super::bytes::Bytes32(B256::repeat_byte(n)), 0);
            let saved = transfers::Entity::find_by_id(key).one(&tx).await?.unwrap();
            assert_eq!(saved.value, value);
            assert_eq!(&saved.value * &saved.rate, saved.amount);
        }
        let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
        assert_eq!(saved.paid, paid);
        if kind == "deposit" {
            // The 40 tokens keep their two original values even as rates change.
            tx.execute_unprepared("UPDATE market SET prices='{\"TEST\":\"2\"}';")
                .await?;
            lower_minimum(&tx, 40).await?;
            let credit = domain_events::Entity::find()
                .filter(domain_events::Column::Kind.eq("deposit.credited"))
                .one(&tx)
                .await?
                .context("credit after lowering the minimum")?;
            assert_eq!(credit.payload["currency"], "USD");
            assert_eq!(credit.payload["credit"], "15.00");
            assert_eq!(credit.payload["rate"], "4");
        }
        tx.rollback().await?;
    }
    // Even a previously quoted address needs a current price.
    for unavailable in [
        "DELETE FROM market",
        "UPDATE market SET updated=now()-interval '2 days'",
    ] {
        let tx = db.begin().await?;
        tx.execute_unprepared("UPDATE orders SET kind='deposit',amount=0,deposit_precision=2")
            .await?;
        tx.execute_unprepared(unavailable).await?;
        assert!(ingestion::apply(&tx, 1, 1, 100, &[movement(Direction::Incoming)]).await?);
        let observation = receiver_observations::Entity::find()
            .one(&tx)
            .await?
            .context("unpriced deposit")?;
        assert_eq!(observation.reason, "unpriced");
        let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
        assert_eq!(saved.paid, 0);
        let mut request = json!({"id":"order","chain":1,"tx":observation.tx,"idx":0,"decision":"confirm","rate":"3"});
        let preview = tx.begin().await?;
        request["preview"] = review::resolve(&preview, "test-app", "owner", &request, true).await?;
        preview.rollback().await?;
        assert_eq!(request["preview"]["credit"], "3.33");
        review::resolve(&tx, "test-app", "owner", &request, false).await?;
        let history = serde_json::to_value(history::page(&tx, &saved, None).await?)?;
        assert_eq!(history["transactions"].as_array().unwrap().len(), 1);
        assert_eq!(history["transactions"][0]["status"], "confirmed");
        assert!(history["transactions"][0]["credit_id"].is_string());
        assert_eq!(deposit_credits::Entity::find().count(&tx).await?, 1);
        assert_eq!(receiver_observations::Entity::find().count(&tx).await?, 0);
        tx.rollback().await?;
    }
    tokio::try_join!(pay(&db, 1), pay(&db, 2), pay(&db, 1))?;
    let kinds: Vec<String> = domain_events::Entity::find()
        .select_only()
        .column(domain_events::Column::Kind)
        .into_tuple()
        .all(&db)
        .await?;
    let count = |kind: &str| kinds.iter().filter(|saved| *saved == kind).count();
    assert_eq!(kinds.len(), 4);
    assert_eq!((count("payment.paid"), count("payment.excess")), (1, 1));
    let tx = db.begin().await?;
    for _ in 0..2 {
        crate::sweeps::candidates::defer(&tx, &["quote-1"]).await?;
    }
    let deferred = quotes::Entity::find_by_id("quote-1")
        .one(&tx)
        .await?
        .unwrap();
    assert_eq!(deferred.sweep_failures, 1);
    assert!(deferred.sweep_retry_at.is_some());
    for _ in 0..2 {
        ingestion::apply(&tx, 1, 2, 101, &[movement(Direction::Swept)]).await?;
    }
    tx.commit().await?;
    assert_eq!(sweep_postings::Entity::find().count(&db).await?, 1);
    let swept = quotes::Entity::find_by_id("quote-1")
        .one(&db)
        .await?
        .unwrap();
    assert_eq!(swept.sweep_failures, 0);
    assert!(swept.sweep_retry_at.is_none());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let (sink, mut received) = tokio::sync::mpsc::channel(2);
    let server = Router::new().route(
        "/",
        post(move |headers: HeaderMap, body: Bytes| async move {
            sink.send((headers, body)).await.unwrap();
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let secret = format!("whsec_{}", STANDARD.encode(rand::random::<[u8; 32]>()));
    applications::Entity::update(applications::ActiveModel {
        id: Set("test-app".into()),
        webhook: Set(Some(endpoint)),
        hook_key: Set(Some(secret.clone())),
        ..Default::default()
    })
    .exec_without_returning(&db)
    .await?;
    let tx = db.begin().await?;
    let mut extra = movement(Direction::Incoming);
    extra.movement.tx = B256::repeat_byte(3);
    ingestion::apply(&tx, 1, 3, 102, &[extra]).await?;
    tx.commit().await?;
    tokio::try_join!(dispatcher::dispatch(&db), dispatcher::dispatch(&db))?;
    let deliveries = outbox::Entity::find().count(&db).await?;
    assert_eq!(deliveries, 1);
    let app = context::build(db.clone()).await?;
    streams::publish(&app).await?;
    let mut inbox = streams::Inbox::new(&app, "webhooks");
    let message = inbox.receive(false).await?.context("stream message")?;
    let hook = jobs::claim(&db, worker, message.get("id"))
        .await?
        .context("new delivery")?;
    assert!(hook.key.starts_with("evt_"));
    let outcome = webhooks::deliver(&app, &hook).await?;
    assert!(matches!(outcome, ResultState::Success(Some(200))));
    jobs::finish(&db, worker, &hook, outcome).await?;
    inbox.ack(message).await?;
    let tx = db.begin().await?;
    webhooks::redeliver(&tx, "test-app", &hook.key).await?;
    tx.commit().await?;
    // No stream wake-up: the PostgreSQL recovery scan must still claim the redelivery.
    let retry = jobs::claim(&db, worker, None).await?.context("retry")?;
    assert_eq!(hook.key, retry.key);
    let outcome = webhooks::deliver(&app, &retry).await?;
    jobs::finish(&db, worker, &retry, outcome).await?;
    let (first, body) = received.recv().await.unwrap();
    let (second, repeated) = received.recv().await.unwrap();
    assert_eq!(first["webhook-id"], second["webhook-id"]);
    assert_eq!(body, repeated);
    let timestamp = first["webhook-timestamp"].to_str()?.parse()?;
    let signature = standardwebhooks::Webhook::new(&secret)?.sign(&hook.key, timestamp, &body)?;
    assert_eq!(first["webhook-signature"], signature);
    let history = webhooks::history(&db, "test-app", &json!({"search":"order"})).await?;
    let newest = &history["deliveries"][0];
    assert_eq!(newest["id"], hook.key);
    assert!(newest["due"].is_null());
    assert!(newest["delivered"].is_string());
    assert_eq!(newest["history"].as_array().unwrap().len(), 2);
    assert_eq!(newest["state"], "succeeded");
    server.abort();

    // The job may be recovered from PostgreSQL even when Redis loses its group.
    let stream = "rillpay:jobs:webhooks";
    redis::cmd("DEL")
        .arg(stream)
        .query_async::<i64>(&mut app.queue.clone())
        .await?;
    assert!(inbox.receive(false).await.is_err());
    assert!(inbox.receive(false).await?.is_none());
    let tx = db.begin().await?;
    webhooks::redeliver(&tx, "test-app", &hook.key).await?;
    tx.commit().await?;
    streams::publish(&app).await?;
    let message = inbox.receive(false).await?.context("queue restored")?;
    assert_eq!(message.get::<i64>("id"), Some(hook.id));
    let recovered = jobs::claim(&db, worker, message.get("id"))
        .await?
        .context("restored job")?;
    jobs::finish(&db, worker, &recovered, ResultState::Success(Some(200))).await?;
    inbox.ack(message).await?;
    Ok(())
}

async fn check_sweep_batches(db: &DatabaseConnection) -> Result<()> {
    use crate::sweeps::candidates::{Policy, due};

    let policy = |threshold: i32| Policy {
        currency: "USD".into(),
        threshold: Some(threshold.into()),
        large_threshold: Some(1000.into()),
        batch_trigger: Some(16),
        max_wait_hours: Some(24),
    };

    let tx = db.begin().await?;
    let default_policy = policy(50);
    tx.execute_unprepared(
        "INSERT INTO receivers(address,salt,order_id,slot)
            SELECT decode(lpad(to_hex(n),40,'0'),'hex'),decode(lpad(to_hex(n),64,'0'),'hex'),'order',n
            FROM generate_series(2,16) n;
         INSERT INTO quotes(id,order_id,asset,address,rate,source)
            SELECT 'extra-'||slot,'order','asset-1',address,1,'fixed' FROM receivers WHERE slot>1;
         UPDATE quotes SET balance=10,pending_since=now()-interval '6 minutes'
            WHERE id LIKE 'quote-%' OR id IN ('extra-2','extra-3','extra-4');",
    ).await?;
    // $40 on chain 1 plus $10 on chain 2 cannot trigger a sweep together.
    assert!(due(&tx, 300, &default_policy).await?.is_empty());
    tx.execute_unprepared("UPDATE quotes SET balance=10,pending_since=now() WHERE id='extra-5'")
        .await?;
    let batch = due(&tx, 300, &default_policy).await?;
    assert_eq!(batch.len(), 5);
    assert!(batch.iter().all(|row| row.item.chain == 1));
    tx.execute_unprepared("UPDATE quotes SET pending_since=now()")
        .await?;
    assert!(due(&tx, 300, &default_policy).await?.is_empty());
    tx.execute_unprepared("UPDATE quotes SET balance=1 WHERE asset='asset-1'")
        .await?;
    assert_eq!(due(&tx, 300, &default_policy).await?.len(), 16);
    // Disabling the count trigger prevents 16 small balances from firing.
    let no_count = Policy {
        batch_trigger: None,
        ..default_policy.clone()
    };
    assert!(due(&tx, 300, &no_count).await?.is_empty());
    // A lower custom count trigger fires before 16 balances accumulate.
    tx.execute_unprepared(
        "UPDATE quotes SET sweep_retry_at=now()+interval '1 minute' WHERE id='extra-2'",
    )
    .await?;
    assert!(due(&tx, 300, &default_policy).await?.is_empty());
    let small_count = Policy {
        batch_trigger: Some(15),
        ..default_policy.clone()
    };
    assert_eq!(due(&tx, 300, &small_count).await?.len(), 15);
    tx.execute_unprepared(
        "UPDATE quotes SET pending_since=now()-interval '24 hours' WHERE id='quote-2'",
    )
    .await?;
    let aged = due(&tx, 300, &default_policy).await?;
    assert_eq!(aged.len(), 1);
    assert_eq!(aged[0].item.chain, 2);
    // Disabling max wait stops the aged balance from sweeping; a shorter custom window still fires.
    let no_wait = Policy {
        max_wait_hours: None,
        ..default_policy.clone()
    };
    assert!(due(&tx, 300, &no_wait).await?.is_empty());
    tx.execute_unprepared(
        "UPDATE quotes SET pending_since=now()-interval '7 hours' WHERE id='quote-2'",
    )
    .await?;
    let short_wait = Policy {
        max_wait_hours: Some(6),
        ..default_policy.clone()
    };
    assert_eq!(due(&tx, 300, &short_wait).await?.len(), 1);
    tx.execute_unprepared("UPDATE quotes SET balance=1000,pending_since=now() WHERE id='quote-2'")
        .await?;
    assert_eq!(due(&tx, 300, &policy(2000)).await?.len(), 1);
    // Disabling single-balance trigger keeps a $1000 balance below a $2000 batch threshold.
    let no_large = Policy {
        large_threshold: None,
        ..policy(2000)
    };
    assert!(due(&tx, 300, &no_large).await?.is_empty());
    // Custom valuation currency (EUR) uses effective_rates for that currency.
    tx.execute_unprepared(
        "INSERT INTO market(fiat,prices,updated) VALUES ('EUR','{\"TEST\":\"2\"}',now())
            ON CONFLICT (fiat) DO UPDATE SET prices=EXCLUDED.prices, updated=EXCLUDED.updated;
         UPDATE quotes SET balance=100,pending_since=now()-interval '6 minutes' WHERE id='quote-2';",
    )
    .await?;
    let eur_policy = Policy {
        currency: "EUR".into(),
        threshold: Some(50.into()),
        large_threshold: None,
        batch_trigger: None,
        max_wait_hours: None,
    };
    let eur = due(&tx, 300, &eur_policy).await?;
    assert_eq!(eur.len(), 1);
    assert_eq!(eur[0].value, Some(50.into()));
    let eur_high = Policy {
        threshold: Some(51.into()),
        ..eur_policy
    };
    assert!(due(&tx, 300, &eur_high).await?.is_empty());
    // Same-symbol valuation currency prices 1:1 without needing a self-pair rate row.
    let self_symbol = Policy {
        currency: "TEST".into(),
        threshold: Some(100.into()),
        large_threshold: None,
        batch_trigger: None,
        max_wait_hours: None,
    };
    let direct = due(&tx, 300, &self_symbol).await?;
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0].value, Some(100.into()));

    // A priced token still observes its value threshold when gas has no rate.
    tx.execute_unprepared(
        "UPDATE quotes SET balance=0;
         UPDATE assets SET contract=decode(repeat('11',20),'hex') WHERE id='asset-2';
         INSERT INTO assets(id,chain,symbol,contract,decimals,enabled)
            VALUES ('gas-2',2,'GAS',decode(repeat('00',20),'hex'),18,true);
         UPDATE quotes SET balance=50,pending_since=now()-interval '6 minutes' WHERE id='quote-2';",
    )
    .await?;
    assert!(due(&tx, 300, &policy(51)).await?.is_empty());
    let priced = due(&tx, 300, &default_policy).await?;
    assert_eq!(priced.len(), 1);
    assert_eq!(priced[0].value, Some(50.into()));
    assert!(priced[0].gas_rate.is_none());

    // Expired quotes cannot price a batch. Wait normally, then allow the sweep when threshold is on.
    tx.execute_unprepared(
        "UPDATE market SET updated=now()-interval '1 day' WHERE fiat='USD';
         UPDATE quotes SET balance=1,pending_since=now() WHERE id='quote-2';",
    )
    .await?;
    assert!(due(&tx, 300, &default_policy).await?.is_empty());
    tx.execute_unprepared(
        "UPDATE quotes SET pending_since=now()-interval '6 minutes' WHERE id='quote-2'",
    )
    .await?;
    let unpriced = due(&tx, 300, &default_policy).await?;
    assert_eq!(unpriced.len(), 1);
    assert!(unpriced[0].value.is_none() && unpriced[0].gas_rate.is_none());
    // When the value threshold is disabled, unpriced tokens still wait for enabled triggers.
    let count_only = Policy {
        currency: "USD".into(),
        threshold: None,
        large_threshold: None,
        batch_trigger: Some(16),
        max_wait_hours: None,
    };
    assert!(due(&tx, 300, &count_only).await?.is_empty());
    tx.rollback().await?;
    Ok(())
}

async fn check_settlement(db: &DatabaseConnection) -> Result<()> {
    for kind in ["payment", "deposit"] {
        let tx = db.begin().await?;
        tx.execute_unprepared(
            "UPDATE orders SET amount=1;
            UPDATE assets SET min_deposit=0;
            UPDATE quotes SET rate=3;
            UPDATE market SET prices=jsonb_build_object('TEST','3');",
        )
        .await?;
        if kind == "deposit" {
            tx.execute_unprepared(
                "UPDATE orders SET kind='deposit', amount=0, deposit_precision=2",
            )
            .await?;
        }
        for n in 1..=3 {
            let mut part = movement(Direction::Incoming);
            part.movement.tx = B256::repeat_byte(n);
            part.movement.units = U256::from(1);
            ingestion::apply(&tx, 1, 1, 100, &[part]).await?;
            if kind == "payment" {
                let due = crate::ledger::valuation::payment_balance(
                    &tx,
                    "order",
                    "quote-1",
                    &1.into(),
                    &3.into(),
                )
                .await?;
                assert_eq!(due, 3 - i32::from(n));
            }
        }
        let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
        assert_eq!(saved.paid, 1);
        if kind == "payment" {
            assert_eq!(saved.status, "paid");
        } else {
            assert_eq!(saved.credited, 1);
            assert_eq!(saved.deposit_remainder, 0);
        }
        tx.rollback().await?;

        let tx = db.begin().await?;
        if kind == "deposit" {
            tx.execute_unprepared(
                "UPDATE orders SET kind='deposit', amount=0, deposit_precision=2",
            )
            .await?;
        }
        tx.execute_unprepared("UPDATE assets SET min_deposit=20")
            .await?;
        ingestion::apply(&tx, 1, 1, 100, &[movement(Direction::Incoming)]).await?;
        lower_minimum(&tx, 10).await?;
        let saved = orders::Entity::find_by_id("order").one(&tx).await?.unwrap();
        assert_eq!(saved.paid, 10);
        if kind == "payment" {
            assert_eq!(saved.status, "paid");
        } else {
            assert_eq!(saved.credited, 10);
        }
        let page = history::page(&tx, &saved, None).await?;
        assert_eq!(page.transactions.len(), 1);
        assert!(!page.transactions[0].accumulating);
        assert_eq!(
            domain_events::Entity::find()
                .filter(domain_events::Column::Kind.is_in(["payment.paid", "deposit.credited"]))
                .count(&tx)
                .await?,
            1
        );
        tx.rollback().await?;
    }
    Ok(())
}

async fn lower_minimum(tx: &sea_orm::DatabaseTransaction, amount: i32) -> Result<()> {
    let asset = assets::Entity::find_by_id("asset-1")
        .one(tx)
        .await?
        .unwrap();
    minimums::change_asset(tx, &asset, amount.into()).await
}
