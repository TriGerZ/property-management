//! Fictional review fixtures shared by the compliance unit tests.
use super::contract::{Contract, Facts, date};

pub(super) fn example_contract(kind: &str) -> Contract {
    Contract {
        id: 1,
        property_id: 2,
        tenant_name: "Locataire fictif".into(),
        property_label: "Bien fictif".into(),
        property_ownership: "personal".into(),
        kind: kind.into(),
        charge_type: "provisions".into(),
        terms_on: date("2026-12-31").unwrap().unwrap(),
        charge_period_ambiguous: false,
        unknown_due_mode: false,
        charge_context: "1:-:provisions".into(),
        rent_cents: Some(90000),
        deposit_cents: Some(90000),
        deposit_basis_rent_cents: Some(90000),
        deposit_basis_kind: Some(kind.into()),
        deposit_basis_advance_months: Some(1),
        deposit_basis_provisional: false,
        qualifying_share: false,
        advance_months: Some(1),
        signed_on: date("2026-10-01").unwrap(),
        energy_class: Some("D".into()),
        revision: 1,
        today: date("2026-12-31").unwrap().unwrap(),
        keys_returned_on: date("2026-11-30").unwrap(),
        start_on: date("2025-01-01").unwrap().unwrap(),
    }
}

pub(super) fn pending_deposit_facts() -> Facts {
    Facts::from_iter(
        [
            ("same", "yes"),
            ("received", "100"),
            ("deductions", "0"),
            ("deposit_state", "pending"),
            ("deposit_keys", "2026-11-30"),
        ]
        .map(|(key, value)| (key.into(), value.into())),
    )
}
