use crate::storage::bytes::{Address, Bytes32};
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "receiver_observations")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub chain: i32,
    #[sea_orm(primary_key, auto_increment = false)]
    pub tx: Bytes32,
    #[sea_orm(primary_key, auto_increment = false)]
    pub idx: i32,
    pub block: i64,
    pub order_id: String,
    pub application_id: String,
    pub address: Address,
    pub contract: Address,
    pub asset: Option<String>,
    #[sea_orm(column_type = "Decimal(Some((78, 0)))")]
    pub units: BigDecimal,
    pub amount: Option<BigDecimal>,
    pub observed: DateTimeWithTimeZone,
    pub reason: String,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub resolution: Option<Json>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
