use super::{create_schema, entity::rpc_nodes, migration::Migrator};
use crate::blockchain::pool;
use anyhow::{Result, ensure};
use sea_orm::{ConnectionTrait, Database, EntityTrait, PaginatorTrait, QueryOrder, QuerySelect};
use sea_orm_migration::MigratorTrait;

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
    assert!(!settings::accepting(&db).await?.contains(&10));
    let head = rpc::block_number(&app, 10).await?;
    scanner::initialize_cursor(&app, 10).await?;
    assert!(settings::accepting(&db).await?.contains(&10));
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
    assert!(!settings::accepting(&db).await?.contains(&10));
    Ok(())
}
