use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "jobs")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub consumer: String,
    pub event_id: Option<Uuid>,
    pub task_key: String,
    pub state: String,
    pub due: DateTimeWithTimeZone,
    pub published_at: Option<DateTimeWithTimeZone>,
    pub lease_until: Option<DateTimeWithTimeZone>,
    pub lease_version: i64,
    pub attempts: i32,
    pub last_error: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    // Only webhook jobs use a delivery ID as their task key, so there is no foreign key.
    #[sea_orm(
        belongs_to = "super::outbox::Entity",
        from = "Column::TaskKey",
        to = "super::outbox::Column::Id"
    )]
    Delivery,
}

impl Related<super::outbox::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Delivery.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
