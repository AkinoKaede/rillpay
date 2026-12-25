use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("rpc_networks")
                    .add_column(
                        ColumnDef::new("accepting")
                            .boolean()
                            .not_null()
                            .default(true),
                    )
                    .add_column(ColumnDef::new("display_name").text().null())
                    .add_column(ColumnDef::new("poll_interval_ms").integer().null())
                    .to_owned(),
            )
            .await?;
        // Existing endpoints were only ever monitored, so an upgrade must not
        // let any of them take part in payments.
        manager
            .alter_table(
                Table::alter()
                    .table("rpc_nodes")
                    .add_column(
                        ColumnDef::new("role")
                            .text()
                            .not_null()
                            .default("monitor")
                            .check(Expr::col("role").is_in(["monitor", "live", "fallback"])),
                    )
                    .add_column(ColumnDef::new("secret_url").binary().null())
                    .to_owned(),
            )
            .await?;
        manager
            .create_table(
                Table::create()
                    .table("rpc_blocked_hosts")
                    .col(ColumnDef::new("host").text().not_null().primary_key())
                    .to_owned(),
            )
            .await?;
        // Discovery always skipped these private relays and block builders.
        let mut hosts = Query::insert();
        hosts.into_table("rpc_blocked_hosts").columns(["host"]);
        for host in ["flashbots", "mevblocker", "relay.", "builder"] {
            hosts.values_panic([host.into()]);
        }
        manager.get_connection().execute(&hosts).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table("rpc_blocked_hosts").to_owned())
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("rpc_nodes")
                    .drop_column("role")
                    .drop_column("secret_url")
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table("rpc_networks")
                    .drop_column("accepting")
                    .drop_column("display_name")
                    .drop_column("poll_interval_ms")
                    .to_owned(),
            )
            .await
    }
}
