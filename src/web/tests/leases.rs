use super::super::{
    AppError, LeaseForm, LeaseSaveError, PartialForm,
    availability::{OccupiedPeriod, free_windows},
    new_tracking,
    pages::{Lease, Pending},
    partial, save_lease, tracking_date_candidate, tracking_date_change,
    validate_financial_tracking, validate_reconciled_dates,
    validation::{check_due, valid_charge_type},
};
use super::{closed_pool, example_page};
use askama::Template;
use axum::{Form, extract::State};
use chrono::{Datelike, NaiveDate};

#[test]
fn a_rent_due_requires_a_positive_total() {
    assert!(check_due(0, 0).is_err());
    assert!(check_due(-1, 200).is_err());
    assert!(check_due(200, -1).is_err());
    assert!(check_due(i64::MAX, 1).is_err());
    assert!(check_due(1, 0).is_ok());
    assert!(check_due(0, 1).is_ok());
    assert!(check_due(70_000, 10_000).is_ok());
}

#[test]
fn lease_editor_preserves_existing_terms_and_decimal_inputs() {
    let mut page = example_page();
    page.property.id = 42;
    page.section = "lease".into();
    page.edit = Lease {
        id: 8,
        tenant_name: "Example tenant".into(),
        tenant_postal_address: "Example address".into(),
        kind: "furnished".into(),
        start_on: "2026-12-01".into(),
        rent_cents: Some(90_000),
        charges_cents: Some(8_050),
        charge_type: "flat".into(),
        due_day: "31".into(),
        deposit: "900,00".into(),
        ..Lease::default()
    };
    let html = page.render().unwrap();
    assert!(html.contains("action=\"/leases\""));
    assert!(html.contains("name=\"property_id\" value=\"42\""));
    assert!(html.contains("name=\"id\" value=\"8\""));
    assert!(html.contains("value=\"furnished\" selected"));
    assert!(html.contains("value=\"flat\" selected"));
    assert!(html.contains("value=\"900,00\""));
    assert!(html.contains("value=\"80,50\""));
    assert!(
        html.contains("name=\"tenant_postal_address\" maxlength=\"200\" value=\"Example address\"")
    );
}

#[test]
fn rejected_lease_renders_error_and_preserves_input_without_exposing_other_tenants() {
    let mut page = example_page();
    page.section = "lease".into();
    page.property.id = 42;
    page.occupied_periods = vec![OccupiedPeriod {
        start_on: "2026-12-01".parse().unwrap(),
        end_on: None,
    }];
    page.availability = free_windows(&page.occupied_periods);
    let mut draft = example_lease_form();
    draft.tenant_name = "Fictitious <tenant>".into();
    page.lease_draft = Some((draft, "Période déjà occupée".into(), 1));
    let html = page.render().unwrap();
    assert!(html.contains("id=\"lease-error\""));
    assert!(html.contains("data-initial-step=\"1\""));
    assert!(!html.contains("Fictitious <tenant>"));
    assert!(html.contains("Fictitious "));
    assert!(html.contains("data-max=\"2026-11-30\""));
    assert!(html.contains("sans fin renseignée"));
    assert!(html.contains("name=\"rent\" inputmode=\"decimal\" value=\"900\""));
}

fn example_lease_form() -> LeaseForm {
    LeaseForm {
        id: 0,
        property_id: 1,
        tenant_name: "Example tenant".into(),
        tenant_email: String::new(),
        tenant_postal_address: None,
        kind: "empty".into(),
        start_on: "2026-12-01".into(),
        end_on: String::new(),
        rent: "900".into(),
        charges: "40".into(),
        charge_type: "provisions".into(),
        due_day: "5".into(),
        deposit: "900".into(),
        ..LeaseForm::default()
    }
}

#[test]
fn historical_financial_tracking_requires_an_explicit_valid_boundary() {
    let start = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(2024, 12, 31).unwrap();
    let cutoff = NaiveDate::from_ymd_opt(2024, 7, 15).unwrap();
    let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
    assert_eq!(
        new_tracking(true, "", "", start, Some(end), today).unwrap(),
        (false, None)
    );
    assert!(new_tracking(false, "", "", start, None, today).is_err());
    assert_eq!(
        new_tracking(false, "start", "", start, None, today).unwrap(),
        (true, None)
    );
    assert_eq!(
        new_tracking(false, "", "", today.with_day(1).unwrap(), None, today).unwrap(),
        (true, Some(today.with_day(1).unwrap()))
    );
    for archived in [true, false] {
        assert_eq!(
            new_tracking(archived, "date", "2024-07-15", start, Some(end), today).unwrap(),
            (true, Some(cutoff))
        );
        assert!(new_tracking(archived, "date", "2023-12-31", start, Some(end), today).is_err());
        assert!(new_tracking(archived, "date", "2025-01-01", start, Some(end), today).is_err());
        assert!(new_tracking(archived, "date", "not-a-date", start, Some(end), today).is_err());
        assert!(new_tracking(archived, "date", "", start, Some(end), today).is_err());
        assert!(new_tracking(archived, "start", "2024-07-15", start, Some(end), today).is_err());
    }
}

#[test]
fn unstarted_fixed_tracking_cutoff_requires_deliberate_choice() {
    let today = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
    let old = NaiveDate::from_ymd_opt(2027, 2, 1).unwrap();
    assert!(tracking_date_candidate(true, old, Some(old), today, today));
    assert!(!tracking_date_candidate(true, old, None, today, today));
    assert!(!tracking_date_candidate(
        true,
        old,
        old.succ_opt(),
        today,
        today
    ));
    assert!(!tracking_date_candidate(
        false,
        old,
        Some(old),
        today,
        today
    ));
    assert!(!tracking_date_candidate(
        true,
        old,
        Some(old),
        today.pred_opt().unwrap(),
        today
    ));
    assert!(!tracking_date_candidate(
        true,
        today,
        Some(today),
        today,
        today
    ));
    assert!(!tracking_date_candidate(true, old, Some(old), old, today));
    assert!(tracking_date_change(true, "", today).is_err());
    assert!(tracking_date_change(true, "tampered", today).is_err());
    assert_eq!(
        tracking_date_change(true, "align", today).unwrap(),
        Some(today)
    );
    assert_eq!(tracking_date_change(true, "keep", today).unwrap(), None);
    assert_eq!(tracking_date_change(false, "", today).unwrap(), None);
    assert!(tracking_date_change(false, "align", today).is_err());
    assert!(tracking_date_change(false, "keep", today).is_err());
}

#[tokio::test]
async fn invalid_lease_dates_amounts_and_tenant_fail_before_database_access() {
    let pool = closed_pool().await;
    let forms = [
        LeaseForm {
            rent: "-1".into(),
            ..example_lease_form()
        },
        LeaseForm {
            rent: "0".into(),
            charges: "0".into(),
            ..example_lease_form()
        },
        LeaseForm {
            tenant_name: " ".into(),
            ..example_lease_form()
        },
        LeaseForm {
            deposit: "1.999".into(),
            ..example_lease_form()
        },
        LeaseForm {
            end_on: "2026-02-30".into(),
            ..example_lease_form()
        },
        LeaseForm {
            end_on: "2026-11-30".into(),
            ..example_lease_form()
        },
        LeaseForm {
            due_day: "0".into(),
            ..example_lease_form()
        },
        LeaseForm {
            due_day: "32".into(),
            ..example_lease_form()
        },
        LeaseForm {
            kind: "invalid".into(),
            ..example_lease_form()
        },
        LeaseForm {
            charge_type: "invalid".into(),
            ..example_lease_form()
        },
        LeaseForm {
            property_id: 0,
            ..example_lease_form()
        },
        LeaseForm {
            tenant_postal_address: Some("é".repeat(201)),
            ..example_lease_form()
        },
        LeaseForm {
            tenant_email: "\0".into(),
            ..example_lease_form()
        },
    ];
    for form in forms {
        assert!(matches!(
            save_lease(&pool, &form).await,
            Err(LeaseSaveError::Validation(AppError::Invalid(_), _)
                | LeaseSaveError::Other(AppError::Invalid(_)))
        ));
    }
}

#[tokio::test]
async fn unconfirmed_period_requires_an_explicit_valid_charge_mode_before_database_access() {
    let pool = closed_pool().await;
    let day = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    for invalid in ["", "unknown"] {
        let form = PartialForm {
            lease_id: 1,
            start: day,
            end: day,
            due_on: day,
            rent: "450".into(),
            charges: "50".into(),
            charge_type: invalid.into(),
            proposal_revision: None,
            lease_revision: None,
        };
        assert!(matches!(
            partial(State(pool.clone()), Form(form)).await,
            Err(AppError::Invalid("Mode de charges invalide"))
        ));
    }
    assert_eq!(valid_charge_type("flat").unwrap(), "flat");
    assert_eq!(valid_charge_type("provisions").unwrap(), "provisions");
}

#[test]
fn pending_period_form_has_no_implicit_charge_mode() {
    let mut page = example_page();
    page.section = "rent".into();
    page.pending.push(Pending {
        lease_id: 1,
        label: "Example property".into(),
        tenant_name: "Example tenant".into(),
        period_start: page.today,
        period_end: page.today,
        rent_cents: 90_000,
        charges_cents: 10_000,
        due_on: page.today,
        charge_type: Some("provisions".into()),
        partial_terms_known: false,
        rebuilt: false,
        lease_version: "test".into(),
        lease_start: page.today,
        lease_end: Some(page.today),
    });
    assert!(page.pending[0].proposal().is_none());
    page.pending[0].partial_terms_known = true;
    assert!(page.pending[0].proposal().is_some());
    page.pending[0].rebuilt = true;
    assert!(page.pending[0].proposal().is_none());
    let html = page.render().unwrap();
    let (_, mode) = html
        .split_once("<select name=\"charge_type\" required>")
        .unwrap();
    let (options, _) = mode.split_once("</select>").unwrap();
    assert!(
        options
            .trim_start()
            .starts_with("<option value=\"\" selected disabled>")
    );
    assert!(options.contains("<option value=\"provisions\">"));
    assert!(options.contains("<option value=\"flat\">"));
    assert_eq!(options.matches(" selected").count(), 1);
    // A known interval uses actual calendar days and keeps the proposed inputs editable.
    let m = &mut page.pending[0];
    m.rebuilt = false;
    m.period_start = NaiveDate::from_ymd_opt(2024, 2, 15).unwrap();
    m.period_end = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
    m.lease_start = m.period_start;
    m.lease_end = None;
    m.partial_terms_known = true;
    m.due_on = NaiveDate::from_ymd_opt(2024, 2, 5).unwrap();
    let proposal = m.proposal().unwrap();
    assert_eq!(
        (
            proposal.days,
            proposal.month_days,
            proposal.rent,
            proposal.charges
        ),
        (15, 29, 46552, 5172)
    );
    assert_eq!(proposal.due_on, m.period_start);
    let html = page.render().unwrap();
    assert!(html.contains("15 jour(s) sur 29"));
    assert!(html.contains("value=\"provisions\" selected"));
    assert!(html.contains("value=\"465,52\""));
    let m = &mut page.pending[0];
    // An uncovered fragment caused by another existing due is not a new whole month.
    m.period_start = NaiveDate::from_ymd_opt(2024, 2, 16).unwrap();
    assert!(m.proposal().is_none());
    m.period_start = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
    m.lease_start = m.period_start;
    m.period_end = m.period_start;
    let proposal = m.proposal().unwrap();
    assert_eq!(
        (proposal.days, proposal.month_days, proposal.rent),
        (1, 31, 2903)
    );
}

#[test]
fn historical_archive_unknown_amounts_are_not_valid_for_tracked_leases() {
    assert!(validate_financial_tracking(false, None, None, None, None, None).is_ok());
    assert!(validate_financial_tracking(true, None, None, None, None, None).is_err());
    assert!(
        validate_financial_tracking(
            true,
            Some(90000),
            Some(0),
            Some(0),
            Some("provisions"),
            Some(1)
        )
        .is_ok()
    );
}

#[test]
fn resolved_departure_dates_cannot_be_erased_or_changed() {
    let departure = NaiveDate::from_ymd_opt(2024, 2, 10);
    let keys = NaiveDate::from_ymd_opt(2024, 2, 12);
    let resolved = NaiveDate::from_ymd_opt(2024, 2, 20);
    assert!(validate_reconciled_dates((departure, keys, None), None, None).is_ok());
    assert!(validate_reconciled_dates((departure, keys, resolved), departure, keys).is_ok());
    assert!(validate_reconciled_dates((departure, keys, resolved), None, keys).is_err());
    assert!(validate_reconciled_dates((departure, None, resolved), departure, keys).is_ok());
    assert!(
        validate_reconciled_dates(
            (departure, None, resolved),
            departure,
            NaiveDate::from_ymd_opt(2024, 2, 21)
        )
        .is_err()
    );
}
