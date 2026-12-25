use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, serde::Serialize)]
#[sea_orm(table_name = "rpc_networks")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub chain: i32,
    pub monitoring: bool,
    pub discovered_at: Option<DateTimeWithTimeZone>,
    pub warning_runs: i32,
    pub min_balance: BigDecimal,
    pub gas_snapshot: Option<Json>,
    pub gas_checked: Option<DateTimeWithTimeZone>,
    #[sea_orm(column_type = "Text")]
    pub gas_state: Option<String>,
    /// Whether new payments may use this network. Scanning, settlement and
    /// sweeps continue either way, because issued addresses stay payable.
    pub accepting: bool,
    #[sea_orm(column_type = "Text")]
    pub display_name: Option<String>,
    pub poll_interval_ms: Option<i32>,
}
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}
