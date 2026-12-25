use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, serde::Serialize)]
#[sea_orm(table_name = "rpc_nodes")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i32,
    #[sea_orm(unique_key = "chain_url")]
    pub chain: i32,
    #[sea_orm(column_type = "Text", unique_key = "chain_url")]
    pub url: String,
    #[sea_orm(column_type = "Text")]
    pub source: String,
    #[sea_orm(column_type = "Text")]
    pub provider: String,
    #[sea_orm(column_type = "Text")]
    pub purpose: String,
    /// WebSocket fallback means a newHeads subscription, never a payment vote.
    #[sea_orm(column_type = "Text")]
    pub role: String,
    /// Explicit choices, including monitoring only, win over automatic selection.
    pub role_override: bool,
    pub weight: i32,
    pub pinned: bool,
    pub enabled: bool,
    pub requested: bool,
    pub removed: bool,
    #[serde(skip)]
    pub credential: Option<Vec<u8>>,
    /// Sealed full address, when `url` hides an API key in its path.
    #[serde(skip)]
    pub secret_url: Option<Vec<u8>>,
    #[sea_orm(column_type = "Text")]
    pub health: String,
    pub latency: Option<i32>,
    pub height: Option<i64>,
    pub capabilities: Json,
    pub checked: Option<DateTimeWithTimeZone>,
    pub last_ok: Option<DateTimeWithTimeZone>,
    pub failures: i32,
    #[sea_orm(column_type = "Text")]
    pub error: Option<String>,
    pub retry_at: Option<DateTimeWithTimeZone>,
    pub revision: i64,
}
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}
