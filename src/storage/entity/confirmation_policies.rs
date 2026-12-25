use crate::storage::bytes::Bytes32;
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "confirmation_policies")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub chain: i32,
    #[sea_orm(column_type = "Text")]
    pub mode: String,
    pub depth: i32,
    pub seen: i64,
    pub seen_hash: Option<Bytes32>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::rpc_networks::Entity",
        from = "Column::Chain",
        to = "super::rpc_networks::Column::Chain"
    )]
    Network,
}

impl Related<super::rpc_networks::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Network.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
