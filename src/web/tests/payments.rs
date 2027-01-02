use super::super::{
    AppError, PartialForm, create_payment,
    dues::{Due, summarize_dues},
    forms, partial,
    payments::PaymentForm,
    validation::cents,
};
use super::{closed_pool, example_page};
use askama::Template;
use axum::{Form, extract::State};
use chrono::NaiveDate;

#[test]
fn deadline_is_inclusive_and_late_settlement_closes_the_balance() {
    let day = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
    let later = day.succ_opt().unwrap();
    let mut due = Due {
        id: 1,
        property_id: 1,
        label: String::new(),
        tenant_name: String::new(),
        period_start: day,
        period_end: day,
        due_on: day,
        expected: 1000,
        paid: 600,
        last_payment: Some(day),
        issued: false,
        requested: String::new(),
        request_revision: "12:7:-:false".into(),
        consent: false,
        delivered: String::new(),
        channel: String::new(),
        delivery_tracked: false,
        charge_type_known: true,
        reconciliation_required: false,
        reconciliation_resolved_on: None,
        reconciliation_note: None,
    };
    assert_eq!(due.balance(), 400);
    assert!(!due.late(&day));
    assert!(due.late(&later));
    due.paid = 1000;
    due.last_payment = Some(later);
    assert!(!due.late(&later));
    assert_eq!(due.status(&later), "Payé en retard");
}

#[test]
fn money_parser_accepts_exact_decimal_and_rejects_malformed_or_excessive_amounts() {
    for (input, expected) in [
        ("0", 0),
        (" 12,3 ", 1_230),
        ("850,99", 85_099),
        ("45.1", 4_510),
        ("0004.05", 405),
        ("1000000000.00", 100_000_000_000),
    ] {
        assert_eq!(cents(input).unwrap(), expected, "{input}");
    }
    for input in [
        "",
        " ",
        "12,345",
        "2.999",
        "-5",
        "1e5",
        "1.2.3",
        ",50",
        "+2",
        "1 000",
        "1,2.3",
        "1000000000.01",
        "9223372036854775807",
        "9223372036854775808",
        "１２",
    ] {
        assert!(cents(input).is_err(), "{input}");
    }
}

#[test]
fn due_status_tone_and_global_actions_cover_all_payment_states() {
    let base = example_page().dues[0].clone();
    let deadline = base.due_on;
    let previous = deadline.pred_opt().unwrap();
    let next = deadline.succ_opt().unwrap();
    let total = base.expected;
    // paid amount, last credit, current date, issued, label, colour, action required.
    let cases = [
        (0, None, previous, false, "À venir", "neutral", false),
        (0, None, deadline, false, "À payer", "neutral", false),
        (0, None, next, false, "En retard", "danger", true),
        (
            500,
            Some(previous),
            deadline,
            false,
            "Partiel",
            "warning",
            false,
        ),
        (
            500,
            Some(previous),
            next,
            false,
            "Partiel en retard",
            "warning",
            true,
        ),
        (total, Some(deadline), next, false, "Payé", "success", true),
        (
            total,
            Some(next),
            next,
            false,
            "Payé en retard",
            "success",
            true,
        ),
        (total, Some(deadline), next, true, "Payé", "success", false),
        (
            total + 1,
            Some(deadline),
            next,
            false,
            "Trop-perçu",
            "warning",
            true,
        ),
    ];
    for (paid, last_payment, today, issued, status, tone, needs_action) in cases {
        let due = Due {
            paid,
            last_payment,
            issued,
            ..base.clone()
        };
        assert_eq!(due.status(&today), status);
        assert_eq!(due.tone(&today), tone, "{status}");
        assert_eq!(due.needs_action(&today), needs_action, "{status}");
        assert_eq!(due.balance(), total - paid, "{status}");
    }
}

#[test]
fn rent_filters_distinguish_partial_overpaid_and_upcoming_payments() {
    let base = example_page().dues[0].clone();
    let deadline = base.due_on;
    let next = deadline.succ_opt().unwrap();
    let previous = deadline.pred_opt().unwrap();
    let filters = [
        "received",
        "outstanding",
        "paid",
        "late",
        "partial",
        "overpaid",
        "upcoming",
    ];
    let cases: [(i64, NaiveDate, &[&str]); 7] = [
        (0, previous, &["outstanding", "upcoming"]),
        (0, deadline, &["outstanding"]),
        (0, next, &["outstanding", "late"]),
        (100, deadline, &["received", "outstanding", "partial"]),
        (100, next, &["received", "outstanding", "late", "partial"]),
        (base.expected, next, &["received", "paid"]),
        (base.expected + 1, next, &["received", "overpaid"]),
    ];
    for (paid, today, expected) in cases {
        let due = Due {
            paid,
            ..base.clone()
        };
        for filter in filters {
            assert_eq!(
                due.matches_filter(filter, &today),
                expected.contains(&filter),
                "{paid}, {today}, {filter}"
            );
        }
        assert!(due.matches_filter("all", &today));
    }
}

#[test]
fn overpayment_requires_reconciliation_and_never_issues_a_receipt() {
    let mut page = example_page();
    page.section = "due".into();
    page.dues[0].paid = page.dues[0].expected + 10_000;
    page.payments.clear();
    let html = page.render().unwrap();
    assert!(html.contains("Rapprochement nécessaire"));
    assert!(html.contains("Trop-perçu"));
    assert!(!html.contains("action=\"/receipts/12?version="));
    assert!(!html.contains("action=\"/payments\""));
}

#[tokio::test]
async fn invalid_payment_amount_and_reference_fail_before_database_access() {
    let pool = closed_pool().await;
    let day = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    for (amount, reference) in [
        ("0", "valid"),
        ("-1", "valid"),
        ("42", " "),
        ("1.999", "valid"),
    ] {
        let form = PaymentForm {
            due_id: 1,
            due_version: "1:2:0:0".into(),
            external_reference: reference.into(),
            received_on: day,
            amount: amount.into(),
        };
        assert!(matches!(
            create_payment(State(pool.clone()), Form(form)).await,
            Err(AppError::Invalid(_))
        ));
    }
    let partial_form = PartialForm {
        lease_id: 1,
        start: day,
        end: day,
        due_on: day,
        rent: "0".into(),
        charges: "0".into(),
        charge_type: "flat".into(),
        proposal_revision: None,
        lease_revision: None,
    };
    assert!(matches!(
        partial(State(pool), Form(partial_form)).await,
        Err(AppError::Invalid(_))
    ));
}

#[test]
fn held_historical_due_is_not_a_new_claim() {
    let mut page = example_page();
    let month = page.dues[0].period_start;
    let today = page.today;
    page.dues[0].reconciliation_required = true;
    let d = &page.dues[0];
    assert!(d.needs_action(&today));
    assert!(!d.late(&today));
    assert!(!d.matches_filter("outstanding", &today));
    assert!(d.matches_filter("reconciliation", &today));
    assert_eq!(d.status(&today), "À régulariser");
    let paid = d.paid;
    let mut dues = vec![d.clone()];
    let summary = summarize_dues(&mut dues, "", month, true, "all", &today);
    assert_eq!(
        (summary.expected, summary.remaining, summary.received),
        (0, 0, paid)
    );
    assert_eq!(summary.tasks.len(), 1);
    dues[0].reconciliation_resolved_on = Some(today);
    assert!(!dues[0].needs_action(&today));
    assert!(!dues[0].matches_filter("outstanding", &today));
    assert_eq!(dues[0].status(&today), "Régularisé hors application");
}

#[test]
fn reconciliation_recovery_never_reopens_a_resolved_historical_due() {
    let mut page = example_page();
    page.section = "due".into();
    page.dues[0].reconciliation_required = true;
    page.form_draft = forms::Draft::test_reconciliation(page.dues[0].id);
    let html = page.render().unwrap();
    assert!(html.contains("FICTIVE NOTE"));
    assert!(html.contains("name=\"resolved_on\""));
    assert!(!html.contains("action=\"/payments\""));
    assert!(!html.contains("/rent/12/identity\""));
    assert!(!html.contains("action=\"/rent/12/request\""));
    page.dues[0].reconciliation_resolved_on = Some(page.today);
    let html = page.render().unwrap();
    assert!(!html.contains("FICTIVE NOTE"));
    assert!(!html.contains("name=\"resolved_on\""));
    assert!(!html.contains("action=\"/payments\""));
}
