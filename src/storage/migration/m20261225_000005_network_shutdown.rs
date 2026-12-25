use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // Existing paused networks may have payable addresses. Keep watching them.
        manager
            .alter_table(
                Table::alter()
                    .table("rpc_networks")
                    .add_column(
                        ColumnDef::new("disabled")
                            .boolean()
                            .not_null()
                            .default(false)
                            .check(
                                Expr::col("disabled")
                                    .eq(false)
                                    .or(Expr::col("accepting").eq(false)),
                            ),
                    )
                    .add_column(
                        ColumnDef::new("start_at_head")
                            .boolean()
                            .not_null()
                            .default(false),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("rpc_networks")
                    .drop_column("disabled")
                    .drop_column("start_at_head")
                    .to_owned(),
            )
            .await
    }
}
