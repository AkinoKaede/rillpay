use sea_orm_migration::prelude::*;

mod m20261225_000001_initial;
mod m20261225_000002_rpc_nodes;
mod m20261225_000003_payment_expiry;
mod m20261225_000004_network_settings;
mod m20261225_000005_network_shutdown;
mod m20261225_000006_payment_reviews;
mod m20261225_000007_rpc_roles;
mod m20261229_000008_sweep_triggers;
mod m20261229_000009_access_rbac;

pub(super) struct Migrator;

impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261225_000001_initial::Migration),
            Box::new(m20261225_000002_rpc_nodes::Migration),
            Box::new(m20261225_000003_payment_expiry::Migration),
            Box::new(m20261225_000004_network_settings::Migration),
            Box::new(m20261225_000005_network_shutdown::Migration),
            Box::new(m20261225_000006_payment_reviews::Migration),
            Box::new(m20261225_000007_rpc_roles::Migration),
            Box::new(m20261229_000008_sweep_triggers::Migration),
            Box::new(m20261229_000009_access_rbac::Migration),
        ]
    }
}
