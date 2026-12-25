use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const INDEX: &str = "rpc_nodes_chain_url_key";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        db.execute_unprepared("LOCK TABLE rpc_nodes IN SHARE ROW EXCLUSIVE MODE")
            .await?;
        // Retain explicit removals and disabled endpoints through rediscovery.
        // Prefer operator configuration, then the most recent probe.
        let keep = Query::select()
            .distinct_on(["chain", "url"])
            .column("id")
            .from("rpc_nodes")
            .order_by("chain", Order::Asc)
            .order_by("url", Order::Asc)
            .order_by("removed", Order::Desc)
            .order_by("enabled", Order::Asc)
            .order_by_expr(Expr::col("credential").is_not_null(), Order::Desc)
            .order_by_expr(Expr::col("source").eq("manual"), Order::Desc)
            .order_by("pinned", Order::Desc)
            .order_by_with_nulls("checked", Order::Desc, NullOrdering::Last)
            .order_by("id", Order::Asc)
            .to_owned();
        // A credential is bound to its original URL. Never silently discard
        // a second keyed configuration or reactivate a removed endpoint.
        let duplicates = Expr::col("id").not_in_subquery(keep);
        let keyed = Query::select()
            .column("id")
            .from("rpc_nodes")
            .and_where(duplicates.clone())
            .and_where(Expr::col("credential").is_not_null())
            .limit(1)
            .to_owned();
        if db.query_one(&keyed).await?.is_some() {
            return Err(DbErr::Migration(
                "Conflicting credentials on duplicate RPC nodes".into(),
            ));
        }
        db.execute(
            Query::delete()
                .from_table("rpc_nodes")
                .and_where(duplicates),
        )
        .await?;
        manager
            .create_index(
                Index::create()
                    .name(INDEX)
                    .table("rpc_nodes")
                    .col("chain")
                    .col("url")
                    .unique()
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(Index::drop().name(INDEX).table("rpc_nodes").to_owned())
            .await
    }
}
