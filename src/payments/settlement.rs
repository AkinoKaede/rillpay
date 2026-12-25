use crate::storage::entity::orders;
use bigdecimal::BigDecimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = EventType)]
pub enum Outcome {
    #[serde(rename = "payment.review")]
    Review,
    #[serde(rename = "payment.partial")]
    Partial,
    #[serde(rename = "payment.paid")]
    Paid,
    #[serde(rename = "payment.excess")]
    Excess,
    #[serde(rename = "deposit.accumulated")]
    Accumulated,
    #[serde(rename = "deposit.credited")]
    Credited,
}

pub struct Settlement {
    pub outcome: Outcome,
    pub total: BigDecimal,
    pub credit: Option<BigDecimal>,
}

fn payment(total: &BigDecimal, amount: &BigDecimal, tolerance: &BigDecimal, paid: bool) -> Outcome {
    if paid {
        Outcome::Excess
    } else if total >= &(amount - tolerance) {
        Outcome::Paid
    } else {
        Outcome::Partial
    }
}

pub fn settle(
    order: &orders::Model,
    total: BigDecimal,
    review: bool,
    credit: Option<BigDecimal>,
) -> Settlement {
    if review {
        return Settlement {
            outcome: Outcome::Review,
            total: order.paid.clone(),
            credit: None,
        };
    }
    let outcome = if order.kind == "deposit" {
        if credit.is_some() {
            Outcome::Credited
        } else {
            Outcome::Accumulated
        }
    } else {
        payment(
            &total,
            &order.amount,
            &order.tolerance,
            order.status == "paid",
        )
    };
    Settlement {
        outcome,
        total,
        credit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tolerance_only_triggers_first_payment() {
        let settle = |total: &str, paid| {
            payment(
                &total.parse().unwrap(),
                &100.into(),
                &"0.50".parse().unwrap(),
                paid,
            )
        };
        assert_eq!(settle("99.49", false), Outcome::Partial);
        assert_eq!(settle("99.50", false), Outcome::Paid);
        assert_eq!(settle("103", true), Outcome::Excess);
    }
}
