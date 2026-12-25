use crate::storage::entity::{orders, transfers};
use bigdecimal::BigDecimal;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QuerySelect};

/// Whether an account converts other assets to its currency. Each transfer to
/// such an account is valued at the rate when it is credited to the ledger.
pub fn converts(order: &orders::Model) -> bool {
    order.kind == "deposit" && order.mixed
}

/// Minimums are measured in tokens for one address, chain and contract.
pub async fn pending_tokens(
    db: &impl ConnectionTrait,
    quote: &str,
    kind: &str,
) -> anyhow::Result<BigDecimal> {
    use transfers::Column as T;
    let rows = transfers::Entity::find().filter(T::Quote.eq(quote));
    let pending = if kind == "deposit" {
        rows.filter(T::Status.eq("confirmed"))
            .filter(T::CreditId.is_null())
            .filter(T::ReadyFor.is_null())
    } else {
        rows.filter(T::PaymentAccumulating.eq(true))
    };
    Ok(pending
        .select_only()
        .column_as(T::Amount.sum(), "tokens")
        .into_tuple::<Option<BigDecimal>>()
        .one(db)
        .await?
        .flatten()
        .unwrap_or_default())
}
