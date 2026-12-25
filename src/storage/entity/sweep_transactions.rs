use crate::storage::bytes::{Address, Bytes32};
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, serde::Serialize)]
#[sea_orm(table_name = "sweep_transactions")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    pub chain: i32,
    pub sender: Address,
    pub nonce: i64,
    #[serde(skip)]
    pub signed_tx: Vec<u8>,
    pub hash: Bytes32,
    #[sea_orm(column_type = "Text")]
    pub state: String,
    pub created_at: DateTimeWithTimeZone,
    pub check_after: DateTimeWithTimeZone,
    pub budget: Option<BigDecimal>,
    pub gas_used: Option<BigDecimal>,
    pub cost: Option<BigDecimal>,
    pub items: Option<i32>,
}
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}
