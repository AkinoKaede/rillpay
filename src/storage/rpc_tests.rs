use super::{create_schema, entity::rpc_nodes, migration::Migrator};
use crate::blockchain::pool;
use anyhow::{Result, ensure};
use sea_orm::{ConnectionTrait, Database, EntityTrait, PaginatorTrait, QueryOrder, QuerySelect};
use sea_orm_migration::MigratorTrait;

#[tokio::test]
#[ignore = "requires the isolated pnpm test:local environment"]
async fn rpc_role_overrides_survive_refresh_and_preserve_payment_routes() -> Result<()> {
    use crate::blockchain::{networks, settings};
    use serde_json::{Value, json};
    use std::sync::Arc;

    ensure!(std::env::var("RILLPAY_TEST_INSTANCE")? == "1");
    let mut database = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    let admin = Database::connect(database.as_str()).await?;
    admin
        .execute_unprepared("CREATE DATABASE rpc_roles")
        .await?;
    database.set_path("/rpc_roles");
    let db = Database::connect(database.as_str()).await?;
    create_schema(&db).await?;
    let mut app = crate::bootstrap::context::build(db.clone()).await?;
    let fast = "https://public-bsc-mainnet.fastnode.io";
    let second = "https://bsc.rpc.sentio.xyz";
    let third = "https://bsc-rpc.publicnode.com";
    let spare = "https://bsc.blockrazor.xyz";
    let ws = "wss://bsc-rpc.publicnode.com";
    let mut deployment = app.networks.get(56)?.deployment.clone();
    deployment["chain_id"] = json!(56);
    deployment["start_block"] = json!(1);
    deployment["public_rpc"] = json!(true);
    Arc::get_mut(&mut app).unwrap().networks = networks::from_manifests(
        [(56, deployment)].into(),
        [(
            56,
            vec![format!("{fast}/"), second.into(), third.into(), ws.into()],
        )]
        .into(),
    )?;
    pool::register(&db, &app.networks).await?;
    settings::refresh(&app).await?;
    let chain = app.networks.get(56)?;
    let reserve = networks::Endpoint::new(spare.parse()?);
    chain.reserves.write().unwrap().push(reserve.clone());
    let inventory = crate::http::rpc_admin::admin(&app, "owner", "rpc-nodes", &json!({})).await?;
    let find = |address: &str| -> Value {
        let rows: Vec<_> = inventory["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|node| node["url"] == address)
            .collect();
        assert_eq!(rows.len(), 1);
        rows[0].clone()
    };
    let first = find(fast);
    assert_eq!(first["role"], "live");
    assert_eq!(first["source"], "seed");
    assert_eq!(find(spare)["role"], "fallback");
    assert_eq!(find(ws)["role"], "subscribe");
    assert!(
        find("https://rpc.sentio.xyz/bsc")
            .get("provider_in_use")
            .is_none()
    );
    let change = async |node: Value, role: &str| {
        crate::http::rpc_admin::admin(
            &app,
            "owner",
            "rpc-role",
            &json!({"chain":56,"id":node["id"],"role":role}),
        )
        .await
    };
    assert_eq!(
        change(first.clone(), "subscribe")
            .await
            .unwrap_err()
            .to_string(),
        "RPC_WSS_REQUIRED"
    );
    assert_eq!(
        change(find(ws), "live").await.unwrap_err().to_string(),
        "RPC_HTTPS_REQUIRED"
    );
    change(find(ws), "monitor").await?;
    assert_eq!(chain.senders().len(), 3);
    change(find(ws), "subscribe").await?;
    change(first.clone(), "fallback").await?;
    assert_eq!(
        chain.senders().last().unwrap().url.as_str(),
        format!("{fast}/")
    );
    change(find(spare), "monitor").await?;
    assert!(!chain.automatic(&reserve.url));
    let toggle = async |enabled: bool| {
        crate::http::rpc_admin::admin(
            &app,
            "owner",
            "rpc-toggle",
            &json!({"chain":56,"ids":[first["id"]],"enabled":enabled}),
        )
        .await
    };
    toggle(false).await?;
    assert_eq!(chain.senders().len(), 2);
    toggle(true).await?;
    assert_eq!(
        chain.senders().last().unwrap().url.as_str(),
        format!("{fast}/")
    );
    change(first.clone(), "monitor").await?;
    assert_eq!(chain.senders().len(), 2);
    assert_eq!(
        change(find(second), "monitor")
            .await
            .unwrap_err()
            .to_string(),
        "RPC_QUORUM_REQUIRED"
    );
    let disable = json!({"chain":56,"ids":[find(second)["id"],find(third)["id"]],"enabled":false});
    assert_eq!(
        crate::http::rpc_admin::admin(&app, "owner", "rpc-toggle", &disable)
            .await
            .unwrap_err()
            .to_string(),
        "RPC_SENDER_REQUIRED"
    );
    pool::seed(&db).await?;
    pool::register(&db, &app.networks).await?;
    settings::refresh(&app).await?;
    assert_eq!(chain.senders().len(), 2);
    assert!(!chain.automatic(&reserve.url));
    let inventory = crate::http::rpc_admin::admin(&app, "owner", "rpc-nodes", &json!({})).await?;
    for row in inventory["nodes"].as_array().unwrap() {
        if row["url"] == ws {
            assert_eq!(row["role"], "subscribe");
            assert_eq!(row["automatic"], false);
        }
        if row["url"] == fast || row["url"] == spare {
            assert_eq!(row["role"], "monitor");
            assert_eq!(row["source"], "seed");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires the isolated pnpm test:local environment"]
async fn upgrade_unversioned_nodes_and_reseed_concurrently() -> Result<()> {
    ensure!(std::env::var("RILLPAY_TEST_INSTANCE")? == "1");
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    let admin = Database::connect(url.as_str()).await?;
    admin
        .execute_unprepared("CREATE DATABASE rpc_tests")
        .await?;
    url.set_path("/rpc_tests");
    let db = Database::connect(url.as_str()).await?;
    Migrator::up(&db, Some(1)).await?;
    db.execute_unprepared(
        "DROP TABLE seaql_migrations;
         INSERT INTO rpc_networks (chain, monitoring, warning_runs, min_balance)
            VALUES (56, true, 20, 0), (8453, true, 20, 0);
         INSERT INTO rpc_nodes (chain,url,source,provider,purpose,weight,pinned,enabled,
            requested,removed,health,capabilities,failures,revision)
         SELECT chain,'https://node.test',source,'node.test','read',weight,false,true,
            false,removed,'unknown','[]',0,0
         FROM (VALUES (56,'seed',1,false), (56,'seed',1,true),
                      (8453,'manual',8,false), (8453,'seed',1,false))
         AS old(chain,source,weight,removed);",
    )
    .await?;
    db.execute_unprepared("UPDATE rpc_nodes SET credential = 'fixture' WHERE chain = 8453")
        .await?;
    assert!(create_schema(&db).await.is_err());
    // Only the first migration has run, so later columns cannot be selected yet.
    let old = rpc_nodes::Entity::find()
        .select_only()
        .column(rpc_nodes::Column::Id);
    assert_eq!(old.count(&db).await?, 4);
    db.execute_unprepared("UPDATE rpc_nodes SET credential = NULL WHERE source = 'seed'")
        .await?;
    tokio::try_join!(create_schema(&db), create_schema(&db))?;
    let rows = rpc_nodes::Entity::find()
        .order_by_asc(rpc_nodes::Column::Chain)
        .all(&db)
        .await?;
    assert_eq!(rows.len(), 2);
    assert!(rows[0].removed);
    assert_eq!(rows[1].weight, 8);
    assert!(rows[1].credential.is_some());
    // An upgrade never lets an existing endpoint take part in payments.
    assert!(
        rows.iter()
            .all(|row| row.role == "monitor" && row.secret_url.is_none())
    );
    pool::seed(&db).await?;
    let count = rpc_nodes::Entity::find().count(&db).await?;
    tokio::try_join!(pool::seed(&db), pool::seed(&db))?;
    assert_eq!(rpc_nodes::Entity::find().count(&db).await?, count);
    let confirmations = super::entity::confirmation_policies::Entity::find_by_id(137);
    crate::blockchain::confirmations::seed(&db).await?;
    let polygon = confirmations.clone().one(&db).await?.unwrap();
    assert_eq!(polygon.mode, "finalized");
    db.execute_unprepared(
        "UPDATE confirmation_policies SET mode='confirmations', depth=20 WHERE chain=137",
    )
    .await?;
    crate::blockchain::confirmations::seed(&db).await?;
    let saved = confirmations.one(&db).await?.unwrap();
    assert_eq!((saved.mode.as_str(), saved.depth), ("confirmations", 20));
    assert!(Migrator::get_pending_migrations(&db).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires the isolated pnpm test:local environment"]
async fn first_activation_and_resume() -> Result<()> {
    use super::entity::cursor_state;
    use crate::blockchain::{rpc, scanner, settings};
    ensure!(std::env::var("RILLPAY_TEST_INSTANCE")? == "1");
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    let admin = Database::connect(url.as_str()).await?;
    admin
        .execute_unprepared("CREATE DATABASE activation_tests")
        .await?;
    url.set_path("/activation_tests");
    let db = Database::connect(url.as_str()).await?;
    create_schema(&db).await?;
    let app = crate::bootstrap::context::build(db.clone()).await?;
    db.execute_unprepared(
        "UPDATE confirmation_policies SET depth=2 WHERE chain=10;
        UPDATE rpc_networks SET start_at_head=true, disabled=true, accepting=false WHERE chain=10",
    )
    .await?;
    settings::refresh(&app).await?;
    assert!(rpc::block_number(&app, 10).await.is_err());
    assert!(scanner::initialize_cursor(&app, 10).await.is_err());
    db.execute_unprepared("UPDATE rpc_networks SET disabled=false, accepting=true WHERE chain=10")
        .await?;
    settings::refresh(&app).await?;
    assert!(
        !settings::accepting(&db, Some(&app.networks))
            .await?
            .contains(&10)
    );
    let head = rpc::block_number(&app, 10).await?;
    scanner::initialize_cursor(&app, 10).await?;
    assert!(
        settings::accepting(&db, Some(&app.networks))
            .await?
            .contains(&10)
    );
    let saved = cursor_state::Entity::find_by_id(10)
        .one(&db)
        .await?
        .unwrap();
    assert_eq!(saved.height, head - 2);
    db.execute_unprepared("UPDATE rpc_networks SET disabled=true, accepting=false WHERE chain=10")
        .await?;
    settings::refresh(&app).await?;
    assert!(!app.networks.running(10));
    db.execute_unprepared("UPDATE rpc_networks SET disabled=false WHERE chain=10")
        .await?;
    settings::refresh(&app).await?;
    rpc::rpc(&app, 10, "anvil_mine", serde_json::json!(["0x3"])).await?;
    scanner::initialize_cursor(&app, 10).await?;
    assert_eq!(
        cursor_state::Entity::find_by_id(10).one(&db).await?,
        Some(saved)
    );
    assert!(
        !settings::accepting(&db, Some(&app.networks))
            .await?
            .contains(&10)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the isolated pnpm test:local environment"]
async fn preview_reuses_the_tip_and_only_falls_back_for_failed_logs() -> Result<()> {
    use super::entity::{confirmation_policies, cursor_state};
    use crate::blockchain::{confirmations::Policy, networks, scanner, settings};
    use alloy::primitives::B256;
    use axum::{Json, Router, routing::post};
    use serde_json::{Value, json};
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    ensure!(std::env::var("RILLPAY_TEST_INSTANCE")? == "1");
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    let admin = Database::connect(url.as_str()).await?;
    admin
        .execute_unprepared("CREATE DATABASE preview_tests")
        .await?;
    url.set_path("/preview_tests");
    let db = Database::connect(url.as_str()).await?;
    create_schema(&db).await?;
    let mut app = crate::bootstrap::context::build(db.clone()).await?;
    db.execute_unprepared(
        "UPDATE confirmation_policies SET depth=2 WHERE chain=10;
         UPDATE rpc_networks SET disabled=false, start_at_head=false, poll_interval_ms=900 WHERE chain=10",
    ).await?;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let mut deployment = app.networks.get(10)?.deployment.clone();
    deployment["chain_id"] = json!(10);
    deployment["start_block"] = json!(1);
    Arc::get_mut(&mut app).unwrap().networks =
        networks::from_manifests([(10, deployment)].into(), [(10, vec![endpoint])].into())?;
    settings::refresh(&app).await?;

    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    let route = post(move |Json(request): Json<Value>| {
        let recorded = recorded.clone();
        async move {
            let mut calls = recorded.lock().unwrap();
            let params = &request["params"];
            let method = request["method"].as_str().unwrap();
            calls.push((method.to_owned(), params.clone()));
            let result = match method {
                "eth_chainId" => json!("0xa"),
                // Hold the head still for a poll, then confirm block one.
                "eth_blockNumber" => {
                    let polls = calls.iter().filter(|(m, _)| m == method).count();
                    if polls <= 2 {
                        json!("0x1")
                    } else {
                        json!("0x2")
                    }
                }
                "eth_getBlockByNumber" if params[0] == "safe" || params[0] == "finalized" => {
                    json!({"number":"0x1", "hash":B256::with_last_byte(1), "transactions":[B256::repeat_byte(1)]})
                }
                "eth_getBlockByNumber" => {
                    let height = if params[0] == "0x1" { 1 } else { 2 };
                    let tx = B256::repeat_byte(height);
                    let transactions = if params[1] == true {
                        json!([{"hash":tx, "to":alloy::primitives::Address::repeat_byte(1),
                            "value":"0x1","transactionIndex":"0x0"}])
                    } else {
                        json!([tx])
                    };
                    json!({"number":params[0],"hash":B256::with_last_byte(height),
                        "parentHash":B256::with_last_byte(height-1),"timestamp":"0x1","transactions":transactions})
                }
                "eth_getLogs" if params[0]["blockHash"] == json!(B256::with_last_byte(1)) => {
                    json!([])
                }
                "eth_getLogs" => return Json(json!({"id":1,"error":{"code":-32601}})),
                "eth_getBlockReceipts" => json!([{"blockHash":B256::with_last_byte(2),
                    "transactionHash":B256::repeat_byte(2),"status":"0x1","logs":[]}]),
                _ => panic!("Unexpected scanner request {method}"),
            };
            Json(json!({"jsonrpc":"2.0","id":1,"result":result}))
        }
    });
    let server = tokio::spawn(axum::serve(listener, Router::new().route("/", route)).into_future());
    let finished = async {
        loop {
            let policy = confirmation_policies::Entity::find_by_id(10)
                .one(&db)
                .await?
                .unwrap();
            if policy.seen == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        anyhow::Ok(())
    };
    let (_stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    tokio::select! {
        () = scanner::watch(app.clone(), 10, stop_rx) => anyhow::bail!("scanner stopped"),
        result = tokio::time::timeout(Duration::from_secs(8), finished) => result??,
    }
    assert_eq!(
        cursor_state::Entity::find_by_id(10)
            .one(&db)
            .await?
            .unwrap()
            .height,
        1
    );
    // A previously settled tag needs no second lookup by number.
    let mut policy = Policy::load(&db, 10).await?;
    for mode in ["safe", "finalized"] {
        policy.mode = mode.into();
        let (ready, header) = policy.ready_with_header(&app, 10, 2, Some(1)).await?;
        assert_eq!(ready, 1);
        assert!(header.is_none());
    }
    server.abort();
    let calls = requests.lock().unwrap();
    let params = |method| {
        calls
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        params("eth_getBlockByNumber"),
        [
            json!(["0x1", true]),
            json!(["0x1", false]),
            json!(["0x2", true]),
            json!(["safe", false]),
            json!(["finalized", false])
        ]
    );
    assert_eq!(params("eth_getBlockReceipts"), [json!(["0x2"])]);
    let logs = params("eth_getLogs");
    assert_eq!(logs.len(), 2);
    assert!(
        logs.iter()
            .all(|p| p[0]["topics"][0].as_array().unwrap().len() == 2)
    );
    Ok(())
}
