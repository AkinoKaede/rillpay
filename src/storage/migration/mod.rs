use sea_orm_migration::prelude::*;

mod m20261225_000001_initial;
mod m20261225_000002_rpc_nodes;
mod m20261225_000003_payment_expiry;

pub(super) struct Migrator;

impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261225_000001_initial::Migration),
            Box::new(m20261225_000002_rpc_nodes::Migration),
            Box::new(m20261225_000003_payment_expiry::Migration),
        ]
    }
}
