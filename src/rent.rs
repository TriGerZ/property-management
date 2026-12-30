//! Montants en centimes d'euro ; aucun flottant ni calcul implicite.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settlement {
    Unpaid,
    Partial { remaining_cents: u64 },
    Paid,
    Overpaid { excess_cents: u64 },
}

/// Une échéance capture les montants réellement dus pour une période.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RentDue {
    pub rent_cents: u64,
    pub charges_cents: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RentError {
    Overflow,
    ZeroDue,
}

impl RentDue {
    pub fn total_cents(self) -> Result<u64, RentError> {
        let total = self
            .rent_cents
            .checked_add(self.charges_cents)
            .ok_or(RentError::Overflow)?;
        if total == 0 {
            Err(RentError::ZeroDue)
        } else {
            Ok(total)
        }
    }

    pub fn settlement(self, allocated_cents: u64) -> Result<Settlement, RentError> {
        let total = self.total_cents()?;
        Ok(match allocated_cents {
            0 => Settlement::Unpaid,
            paid if paid < total => Settlement::Partial {
                remaining_cents: total - paid,
            },
            paid if paid == total => Settlement::Paid,
            paid => Settlement::Overpaid {
                excess_cents: paid - total,
            },
        })
    }

    /// Only a fully reconciled rent is eligible for automatic receipt issuance.
    /// A surplus goes to manual reconciliation, not to an automatic receipt.
    pub fn receipt_eligible(self, allocated_cents: u64) -> Result<bool, RentError> {
        Ok(self.settlement(allocated_cents)? == Settlement::Paid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUE: RentDue = RentDue {
        rent_cents: 90_000,
        charges_cents: 10_000,
    };

    #[test]
    fn full_payment_includes_charges() {
        assert_eq!(DUE.settlement(100_000), Ok(Settlement::Paid));
        assert_eq!(DUE.receipt_eligible(100_000), Ok(true));
    }

    #[test]
    fn no_receipt_for_unpaid_or_partial() {
        assert_eq!(DUE.settlement(0), Ok(Settlement::Unpaid));
        assert_eq!(
            DUE.settlement(90_000),
            Ok(Settlement::Partial {
                remaining_cents: 10_000
            })
        );
        assert_eq!(DUE.receipt_eligible(0), Ok(false));
        assert_eq!(DUE.receipt_eligible(90_000), Ok(false));
    }

    #[test]
    fn surplus_requires_review() {
        assert_eq!(
            DUE.settlement(100_001),
            Ok(Settlement::Overpaid { excess_cents: 1 })
        );
        assert_eq!(DUE.receipt_eligible(100_001), Ok(false));
    }

    #[test]
    fn invalid_or_overflowing_due_rejected() {
        assert_eq!(
            RentDue {
                rent_cents: 0,
                charges_cents: 0
            }
            .total_cents(),
            Err(RentError::ZeroDue)
        );
        assert_eq!(
            RentDue {
                rent_cents: u64::MAX,
                charges_cents: 1
            }
            .total_cents(),
            Err(RentError::Overflow)
        );
    }
}
