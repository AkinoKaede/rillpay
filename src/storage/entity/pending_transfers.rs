use crate::storage::bytes::Bytes32;
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "pending_transfers")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub chain: i32,
    #[sea_orm(primary_key, auto_increment = false)]
    pub tx: Bytes32,
    #[sea_orm(primary_key, auto_increment = false)]
    pub idx: i32,
    pub block: i64,
    pub block_hash: Bytes32,
    pub quote: Option<String>,
    pub order_id: String,
    #[sea_orm(column_type = "JsonBinary")]
    pub movement: Json,
    pub amount: BigDecimal,
    pub incoming: bool,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
