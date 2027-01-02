use super::http::database_error_status;
use super::*;
use super::{
    availability::free_windows,
    dues::summarize_dues,
    navigation::{paginate_documents, paginate_rents},
    pages::{Lease, Pending, adjacent_month},
    payments::PaymentForm,
    properties::{Property, PropertyForm},
    settings::Profile,
    validation::{valid_rooms, valid_row_version, valid_surface},
};
use axum::{
    body::Body,
    extract::{Query, Request},
    http::header,
};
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

pub(super) fn example_page() -> Page {
    let today = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
    let period = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    let due = Due {
        id: 12,
        property_id: 1,
        label: "Example property".into(),
        tenant_name: "Example tenant".into(),
        period_start: period,
        period_end: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        due_on: period,
        expected: 94_000,
        paid: 40_000,
        last_payment: Some(period),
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
    let older = Due {
        id: 13,
        label: "Older outstanding property".into(),
        period_start: month_date("2026-11").unwrap(),
        period_end: NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
        due_on: month_date("2026-11").unwrap(),
        last_payment: month_date("2026-11"),
        ..due.clone()
    };
    let credit = Payment {
        payment_id: 7,
        revision: 0,
        due_id: 12,
        label: "Example property".into(),
        tenant_name: "Example tenant".into(),
        period_start: period,
        received_on: period,
        external_reference: "EXAMPLE-001".into(),
        amount_cents: 40_000,
        receipt_eligible: true,
        receipt_refund_prefix: false,
        receipt_issued: false,
        final_receipt_issued: false,
        reconciliation_required: false,
        delivery_tracked: false,
        delivery_revision: "7:12:-:false".into(),
        consent: false,
        delivered: String::new(),
        channel: String::new(),
    };
    Page {
        section: String::new(),
        profile: Profile {
            name: "Example landlord".into(),
            address: "Example landlord address".into(),
            receipt_city: "Example city".into(),
            ..Profile::default()
        },
        properties: vec![Property {
            id: 1,
            label: "Example property".into(),
            address: "Example property address".into(),
            occupied: true,
            tenant_name: "Example tenant".into(),
            current_amount: 94_000,
            ..Property::default()
        }],
        property: Property::default(),
        leases: vec![],
        edit: Lease::default(),
        lease_draft: None,
        form_draft: forms::Draft::default(),
        availability: free_windows(&[]),
        occupied_periods: vec![],
        dues: vec![due.clone()],
        tasks: vec![older, due],
        payments: vec![credit.clone()],
        review: Default::default(),
        request_changes: vec![],
        partial_receipts: vec![],
        partial_receipt_tasks: vec![credit],
        deposit_tasks: vec![],
        unmatched_credits: 0,
        pending: vec![],
        today,
        expected: 94_000,
        received: 40_000,
        remaining: 54_000,
        occupied: 1,
        vacant: 0,
        property_count: 1,
        unscheduled: 0,
        saved: false,
        demo: true,
        month: "2026-12".into(),
        month_label: "Décembre 2026".into(),
        month_filter: String::new(),
        previous_month: "2026-11".into(),
        next_month: "2027-01".into(),
        filter: "all".into(),
        browse: Default::default(),
    }
}

#[test]
fn preissue_request_forms_distinguish_initial_recording_correction_and_history() {
    let mut page = example_page();
    page.section = "due".into();
    let initial = page.render().unwrap();
    assert!(initial.contains("name=\"request_revision\" value=\"12:7:-:false\""));
    assert!(!initial.contains("action=\"/rent/12/request/correction\""));
    page.dues[0].requested = "2026-12-01".into();
    page.dues[0].delivery_tracked = true;
    page.dues[0].consent = true;
    page.dues[0].request_revision = "12:7:9:false".into();
    let tracked = page.render().unwrap();
    assert!(tracked.contains("action=\"/rent/12/request/correction\""));
    assert!(tracked.contains("name=\"retract\" value=\"yes\""));
    assert!(!tracked.contains("action=\"/rent/12/request\""));
    page.dues[0].requested.clear();
    page.request_changes.push(delivery::RequestChange {
        due_id: 12,
        old_requested_on: page.today.pred_opt(),
        old_email_agreed: true,
        new_requested_on: None,
        new_email_agreed: true,
        reason: "Mistaken date <audit>".into(),
        changed_on: page.today,
    });
    let withdrawn = page.render().unwrap();
    assert!(withdrawn.contains("Enregistrer la demande reçue"));
    assert!(withdrawn.contains("Historique des rectifications de la demande"));
    assert!(withdrawn.contains("Aucune demande enregistrée · Accord pour courriel recueilli"));
    assert!(!withdrawn.contains("Mistaken date <audit>"));
    assert!(!withdrawn.contains("name=\"retract\""));
    page.dues[0].reconciliation_required = true;
    let held = page.render().unwrap();
    assert!(held.contains("Historique des rectifications de la demande"));
    assert!(!held.contains("action=\"/rent/12/request/correction\""));
    assert!(!held.contains("action=\"/rent/12/request\""));
}

#[test]
fn dashboard_prioritizes_global_actions_and_period_filters() {
    let page = example_page();
    let dashboard = page.render().unwrap();
    assert!(
        dashboard.find("id=\"tasks-heading\"").unwrap()
            < dashboard.find("id=\"month-heading\"").unwrap()
    );
    assert!(dashboard.contains("/rent/13#payment-form"));
    assert!(dashboard.contains("/rent/12#payment-7"));
    assert!(dashboard.contains("Reçu à générer"));
    assert!(dashboard.contains("/rent?month=2026-12&amp;filter=received"));
    assert!(dashboard.contains("/properties?filter=occupied"));
    assert!(dashboard.contains("Enregistrer un paiement"));
    assert!(dashboard.contains("Partiel en retard"));
    assert!(dashboard.contains("Non disponible"));
    assert!(!dashboard.contains("href=\"/finances\""));
    assert!(dashboard.contains("id=\"due-12\""));
    assert_eq!(
        page.display_money(123_456_789),
        "1\u{202f}234\u{202f}567,89"
    );
}

#[test]
fn new_partial_receipt_server_policy_rejects_refund_prefix_but_accepts_clean_eligible_credit() {
    let mut credit = PartialCredit {
        received_on: NaiveDate::from_ymd_opt(2024, 1, 2).unwrap(),
        amount_cents: 40_000,
        paid_to_date: 40_000,
        receipt_eligible: true,
        receipt_refund_prefix: false,
        receipt_issued: false,
    };
    assert!(credit.validate_new_receipt(false).is_ok());
    credit.receipt_refund_prefix = true;
    assert!(matches!(
        credit.validate_new_receipt(false),
        Err(AppError::Invalid(MANUAL_PARTIAL_RECEIPT))
    ));
    // A final receipt or non-partial settlement still uses the existing
    // ineligibility reason. Archive retry bypasses validation in the route,
    // exercised by the real backend integration test.
    assert!(
        matches!(credit.validate_new_receipt(true), Err(AppError::Invalid(message)) if message != MANUAL_PARTIAL_RECEIPT)
    );
    credit.receipt_eligible = false;
    assert!(
        matches!(credit.validate_new_receipt(false), Err(AppError::Invalid(message)) if message != MANUAL_PARTIAL_RECEIPT)
    );
}

#[test]
fn refunded_prefix_keeps_manual_receipt_action_and_preserves_archives() {
    let mut page = example_page();
    page.payments[0].receipt_refund_prefix = true;
    page.partial_receipt_tasks = page.payments.clone();
    page.profile.receipt_city.clear();
    page.browse.identity_pending.insert(12);
    let actions = page.action_items();
    let manual = actions
        .iter()
        .find(|action| action.href == "/rent/12#payment-7")
        .unwrap();
    assert!(manual.title.starts_with("Reçu à établir manuellement"));
    assert_eq!(manual.label, "Vérifier le versement");
    assert!(!manual.detail.contains("€ reçus"));
    assert!(!page.all_actions_resolved());
    page.section = "due".into();
    page.profile.receipt_city = "Example city".into();
    let detail = page.render().unwrap();
    assert!(detail.contains("Reçu à établir manuellement"));
    assert!(detail.contains("Le décompte affiche les affectations actuelles"));
    assert!(!detail.contains("action=\"/payment-receipts/7?version="));
    page.payments[0].receipt_issued = true;
    page.payments[0].delivery_tracked = true;
    page.partial_receipt_tasks = page.payments.clone();
    let archived = page.render().unwrap();
    assert!(archived.contains("href=\"/payment-receipts/7\""));
    assert!(!archived.contains("Reçu à établir manuellement"));
    assert!(
        page.action_items()
            .iter()
            .any(|action| action.href == "/rent/12#payment-delivery-7")
    );
    page.payments[0].final_receipt_issued = true;
    page.partial_receipt_tasks = page.payments.clone();
    assert!(
        !page
            .action_items()
            .iter()
            .any(|action| action.href.starts_with("/rent/12#payment-7"))
    );
}

#[test]
fn due_detail_separates_payment_and_receipt_actions() {
    let mut page = example_page();
    page.section = "due".into();
    let partial = page.render().unwrap();
    assert!(partial.contains("action=\"/payments\""));
    assert!(!partial.contains("action=\"/receipts/12?version="));
    assert!(partial.contains("action=\"/payment-receipts/7?version="));
    page.payments[0].receipt_issued = true;
    let with_receipt = page.render().unwrap();
    assert!(with_receipt.contains("href=\"/payment-receipts/7\""));
    assert!(with_receipt.contains("name=\"delivery_revision\" value=\"7:12:-:false\""));
    assert!(!with_receipt.contains("action=\"/payment-receipts/7?version="));
    page.dues[0].paid = page.dues[0].expected;
    let settled = page.render().unwrap();
    assert!(settled.contains("action=\"/receipts/12?version="));
    assert!(settled.contains(">Générer la quittance</button>"));
    assert!(!settled.contains("href=\"/receipts/12\""));
    assert!(!settled.contains("action=\"/payments\""));
    page.dues[0].issued = true;
    page.payments[0].final_receipt_issued = true;
    let issued = page.render().unwrap();
    assert!(issued.contains("href=\"/receipts/12\""));
    assert!(issued.contains("Quittance générée"));
    assert!(issued.contains(">Télécharger la quittance</a>"));
    assert!(issued.contains("Remise non renseignée (historique)"));
    assert!(issued.contains("Remplacé par la quittance"));
    assert!(issued.contains("href=\"/payment-receipts/7\""));
    assert!(!issued.contains("action=\"/receipts/12?version="));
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
fn required_fields_trim_and_count_unicode_characters() {
    assert_eq!(required("  Éloïse  ").unwrap(), "Éloïse");
    assert!(required(" \n\t ").is_err());
    assert!(required(&"é".repeat(200)).is_ok());
    assert!(required(&"é".repeat(201)).is_err());
}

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
fn calendar_navigation_accepts_only_valid_months_and_crosses_years() {
    assert_eq!(
        adjacent_month(month_date("2026-12").unwrap(), 1),
        month_date("2027-01").unwrap()
    );
    assert_eq!(
        adjacent_month(month_date("2026-12").unwrap(), -1),
        month_date("2026-11").unwrap()
    );
    assert_eq!(
        adjacent_month(month_date("2027-01").unwrap(), -1),
        month_date("2026-12").unwrap()
    );
    assert_eq!(
        adjacent_month(month_date("2024-02").unwrap(), 1),
        month_date("2024-03").unwrap()
    );
    for input in [
        "",
        "2026",
        "2026-1",
        "2026-00",
        "2026-13",
        "2026-12-01",
        "abcd-12",
    ] {
        assert!(month_date(input).is_none(), "{input}");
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
fn amounts_for_inputs_and_display_are_consistent() {
    let page = example_page();
    for (value, input, display) in [
        (0, "0,00", "0,00"),
        (9, "0,09", "0,09"),
        (123_456, "1234,56", "1\u{202f}234,56"),
        (-123_456, "−1234,56", "−1\u{202f}234,56"),
    ] {
        assert_eq!(page.money(value), input);
        assert_eq!(page.display_money(value), display);
        if value >= 0 {
            assert_eq!(cents(input).unwrap(), value);
        }
    }
    assert_eq!(page.date_label("2024-02-29"), "29/02/2024");
    assert_eq!(page.date_label(""), "");
}

#[test]
fn navigation_and_filters_remain_scoped_to_the_property() {
    let mut page = example_page();
    page.section = "due".into();
    assert_eq!(page.nav(), "rent");
    assert_eq!(page.rent_path(), "/rent");
    page.section = "properties/new".into();
    assert_eq!(page.nav(), "properties");
    page.property.id = 42;
    page.section = "rent".into();
    page.filter = "partial".into();
    let html = page.render().unwrap();
    assert_eq!(page.nav(), "properties");
    assert_eq!(page.rent_path(), "/properties/42/rent");
    assert!(html.contains("action=\"/properties/42/rent\""));
    assert!(html.contains("value=\"partial\" selected"));
    assert!(html.contains("href=\"/properties/42/rent\""));
    page.section = "documents".into();
    page.dues.clear();
    let html = page.render().unwrap();
    assert!(html.contains("Aucune quittance générée"));
    assert!(html.contains("Aucun reçu de paiement partiel généré"));
    assert!(html.contains("href=\"/properties/42/rent\""));
}

#[test]
fn archived_documents_show_distinct_downloads_and_truthful_delivery_status() {
    let mut page = example_page();
    page.section = "documents".into();
    page.dues[0].issued = true;
    page.dues[0].paid = page.dues[0].expected;
    page.partial_receipts = page.payments.clone();
    page.partial_receipts[0].receipt_issued = true;
    page.partial_receipts[0].final_receipt_issued = true;
    let html = page.render().unwrap();
    assert!(html.contains("href=\"/receipts/12\""));
    assert!(html.contains("href=\"/payment-receipts/7\""));
    assert!(html.contains("Remplacé par la quittance"));
    assert!(html.contains("Remise non renseignée (historique)"));
    assert!(!html.contains("action=\"/receipts/12?version="));
    assert!(!html.contains("action=\"/payment-receipts/7?version="));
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

#[test]
fn new_property_requires_landlord_setup_and_user_text_is_escaped() {
    let mut page = example_page();
    page.section = "properties/new".into();
    page.profile.name.clear();
    let html = page.render().unwrap();
    assert!(html.contains("Configurer le bailleur"));
    assert!(!html.contains("action=\"/properties\""));
    page.profile.name = "Example landlord".into();
    assert!(page.render().unwrap().contains("action=\"/properties\""));
    page.section = "properties".into();
    page.properties[0].label = "<script>alert(1)</script>".into();
    let html = page.render().unwrap();
    assert!(html.contains("&#60;script&#62;alert(1)&#60;/script&#62;"));
    assert!(!html.contains("<script>alert(1)</script>"));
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

#[tokio::test]
async fn pdf_download_preserves_bytes_and_attachment_headers() {
    let pdf = b"%PDF-1.7\nfictional\n%%EOF".to_vec();
    for name in ["quittance", "recu-paiement"] {
        let response = pdf_download(pdf.clone(), name, 12).unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/pdf");
        assert_eq!(
            response.headers()[header::CONTENT_DISPOSITION],
            format!("attachment; filename={name}-12.pdf")
        );
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), pdf.as_slice());
    }
    assert!(pdf_download(pdf, "invalid\nname", 1).is_err());
}

#[tokio::test]
async fn web_errors_preserve_status_and_do_not_leak_database_details() {
    let cases = [
        (
            AppError::Invalid("Champ invalide"),
            StatusCode::BAD_REQUEST,
            "Champ invalide",
        ),
        (
            AppError::Missing,
            StatusCode::NOT_FOUND,
            "Élément introuvable",
        ),
        (
            AppError::DuplicatePaymentReference,
            StatusCode::CONFLICT,
            "Cette référence de paiement existe déjà",
        ),
        (
            AppError::Database(sqlx::Error::Protocol("secret connection details".into())),
            StatusCode::INTERNAL_SERVER_ERROR,
            "Erreur interne",
        ),
        (
            AppError::Database(sqlx::Error::RowNotFound),
            StatusCode::NOT_FOUND,
            "Élément introuvable",
        ),
        (
            AppError::Database(sqlx::Error::PoolClosed),
            StatusCode::SERVICE_UNAVAILABLE,
            "Service temporairement indisponible",
        ),
        (
            AppError::Database(sqlx::Error::Io(std::io::Error::other(
                "secret connection details",
            ))),
            StatusCode::SERVICE_UNAVAILABLE,
            "Service temporairement indisponible",
        ),
    ];
    for (error, status, message) in cases {
        let response = error.into_response();
        assert_eq!(response.status(), status);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        assert!(body.contains(message));
        assert!(!body.contains("secret connection details"));
    }
}

#[tokio::test]
async fn local_middleware_rejects_external_hosts_and_cross_origin_writes() {
    use axum::http::Method;
    use tower::ServiceExt;
    let app = crate::router(closed_pool().await);
    let cases = [
        (Method::GET, Some("localhost:8080"), None, StatusCode::OK),
        (Method::HEAD, Some("127.0.0.1:8082"), None, StatusCode::OK),
        (Method::GET, None, None, StatusCode::FORBIDDEN),
        (
            Method::GET,
            Some("localhost.example.com"),
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some("localhost:8080"),
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some("localhost:8080"),
            Some("https://example.com"),
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some("localhost:8080"),
            Some("http://localhost:8081"),
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some("localhost:8080"),
            Some("http://localhost:8080"),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Method::DELETE,
            Some("127.0.0.1:8082"),
            Some("http://127.0.0.1:8082"),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ];
    for (method, host, origin, expected) in cases {
        let mut request = Request::builder().method(method.clone()).uri("/livez");
        if let Some(host) = host {
            request = request.header(header::HOST, host);
        }
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            expected,
            "{method}, {host:?}, {origin:?}"
        );
        if expected != StatusCode::FORBIDDEN {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
            let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap();
            assert!(policy.contains("frame-ancestors 'none'"));
            assert!(policy.contains("form-action 'self'"));
        }
    }
}

// A closed, lazy pool cannot contact PostgreSQL. Validation must fail before any DB access.
async fn closed_pool() -> PgPool {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgresql://test:test@127.0.0.1:1/test")
        .unwrap();
    pool.close().await;
    pool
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

#[test]
fn owner_editor_versions_are_canonical_and_rendered() {
    assert!(valid_row_version("2"));
    assert!(valid_row_version("4294967295"));
    for value in ["", "new", "0", "02", "+2", "2x", "4294967296", " 2"] {
        assert!(!valid_row_version(value));
    }
    let mut page = example_page();
    page.section = "settings".into();
    page.profile = Profile::default();
    assert!(
        page.render()
            .unwrap()
            .contains("name=\"profile_version\" value=\"new\"")
    );
    page.profile.profile_version = "123".into();
    assert!(
        page.render()
            .unwrap()
            .contains("name=\"profile_version\" value=\"123\"")
    );
    page.section = "edit".into();
    page.property = Property {
        id: 8,
        property_version: "456".into(),
        ..Property::default()
    };
    assert!(
        page.render()
            .unwrap()
            .contains("name=\"property_version\" value=\"456\"")
    );
}

#[tokio::test]
async fn invalid_profile_and_property_landlord_fail_before_database_access() {
    let pool = closed_pool().await;
    assert!(matches!(
        settings(State(pool.clone()), Form(Profile::default())).await,
        Err(AppError::Invalid(_))
    ));
    let property_form = || PropertyForm {
        id: 0,
        property_version: String::new(),
        label: "Example property".into(),
        address: "Example address".into(),
        kind: "Apartment".into(),
        surface: "40".into(),
        rooms: "2".into(),
        ownership: "sci".into(),
        use_profile: Some(false),
        landlord_name: Some("Example company".into()),
        landlord_address: Some("Example company address".into()),
        confirm_duplicate: None,
    };
    for form in [
        PropertyForm {
            landlord_address: None,
            ..property_form()
        },
        PropertyForm {
            ownership: "unknown".into(),
            ..property_form()
        },
        PropertyForm {
            surface: "-1".into(),
            ..property_form()
        },
        PropertyForm {
            rooms: "0".into(),
            ..property_form()
        },
        PropertyForm {
            landlord_address: Some("A".repeat(201)),
            ..property_form()
        },
    ] {
        assert!(matches!(
            property(State(pool.clone()), Form(form)).await,
            Err(AppError::Invalid(_))
        ));
    }
    assert!(matches!(
        settings(
            State(pool),
            Form(Profile {
                name: "Example landlord".into(),
                receipt_city: "é".repeat(101),
                ..Profile::default()
            })
        )
        .await,
        Err(AppError::Invalid(_))
    ));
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
fn dashboard_summary_uses_selected_month_but_keeps_actions_from_all_periods() {
    let base = example_page().dues[0].clone();
    let month = base.period_start;
    let today = month.with_day(20).unwrap();
    let mut dues = vec![
        Due {
            id: 1,
            expected: 100_000,
            paid: 120_000,
            ..base.clone()
        },
        Due {
            id: 2,
            period_start: month.with_day(15).unwrap(),
            due_on: month.with_day(15).unwrap(),
            expected: 50_000,
            paid: 20_000,
            last_payment: month.with_day(15),
            ..base.clone()
        },
        Due {
            id: 3,
            expected: 70_000,
            paid: 0,
            period_start: adjacent_month(month, -1),
            period_end: month.pred_opt().unwrap(),
            due_on: adjacent_month(month, -1),
            last_payment: None,
            ..base
        },
    ];
    let summary = summarize_dues(&mut dues, "", month, true, "all", &today);
    assert_eq!(
        (summary.expected, summary.received, summary.remaining),
        (150_000, 140_000, 30_000)
    );
    assert_eq!(dues.iter().map(|d| d.id).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(
        summary.tasks.iter().map(|d| d.id).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
}

#[test]
fn rent_history_filters_are_optional_and_composable() {
    let page = example_page();
    let mut dues = page.tasks.clone();
    let month = page.dues[0].period_start;
    let summary = summarize_dues(&mut dues, "rent", month, false, "partial", &page.today);
    assert_eq!(dues.len(), 2);
    assert!(summary.tasks.is_empty());
    let summary = summarize_dues(&mut dues, "rent", month, true, "partial", &page.today);
    assert_eq!(dues.len(), 1);
    assert_eq!(dues[0].id, 12);
    assert_eq!(summary.remaining, 54_000);
    summarize_dues(&mut dues, "rent", month, true, "paid", &page.today);
    assert!(dues.is_empty());
}

#[test]
fn dashboard_does_not_claim_everything_is_resolved_when_actions_remain() {
    let mut page = example_page();
    page.tasks.clear();
    page.partial_receipt_tasks.clear();
    page.properties[0].occupied = true;
    assert!(page.all_actions_resolved());
    assert!(page.render().unwrap().contains("Tout est à jour"));

    page.unscheduled = 1;
    assert!(!page.all_actions_resolved());
    assert!(!page.render().unwrap().contains("Tout est à jour"));
    page.unscheduled = 0;
    page.vacant = 1;
    assert!(!page.all_actions_resolved());
    page.vacant = 0;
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
    let dashboard = page.render().unwrap();
    assert!(dashboard.contains("Périodes à confirmer"));
    assert!(!dashboard.contains("Tout est à jour"));
    page.pending.clear();
    page.partial_receipt_tasks = page.payments.clone();
    assert!(!page.all_actions_resolved());
    page.partial_receipt_tasks.clear();
    page.tasks = page.dues.clone();
    assert!(!page.all_actions_resolved());
    page.tasks.clear();
    page.profile.name.clear();
    assert!(!page.all_actions_resolved());
    page.profile.name = "Example landlord".into();
    page.properties.clear();
    assert!(!page.all_actions_resolved());
}

fn example_receipt_data() -> ReceiptData {
    let start = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    ReceiptData {
        landlord_name: "Example landlord".into(),
        landlord_address: "Example owner address".into(),
        receipt_city: "Example city".into(),
        tenant_name: "Example tenant".into(),
        tenant_postal_address: "Example tenant address".into(),
        address: "Example property address".into(),
        period_start: start,
        period_end: start.with_day(31).unwrap(),
        last_payment: Some(start.with_day(5).unwrap()),
        charge_type: "provisions".into(),
        rent_cents: 90_000,
        charges_cents: 10_000,
        paid_cents: 100_000,
        demo: true,
    }
}

#[test]
fn rent_filter_and_full_receipt_agree_at_one_cent_boundaries() {
    let mut due = example_page().dues[0].clone();
    let mut receipt = example_receipt_data();
    due.expected = receipt.rent_cents + receipt.charges_cents;
    for delta in [-1, 0, 1] {
        due.paid = due.expected + delta;
        receipt.paid_cents = due.paid;
        assert_eq!(due.balance(), -delta);
        assert_eq!(due.matches_filter("partial", &due.due_on), delta < 0);
        assert_eq!(due.matches_filter("paid", &due.due_on), delta == 0);
        assert_eq!(due.matches_filter("overpaid", &due.due_on), delta > 0);
        assert_eq!(receipt.full_payment_date().is_ok(), delta == 0);
    }
}

#[test]
fn receipt_adapter_requires_exact_payment_and_known_payment_date() {
    let mut data = example_receipt_data();
    assert_eq!(
        data.full_payment_date().unwrap(),
        data.last_payment.unwrap()
    );
    for paid in [0, 99_999, 100_001] {
        data.paid_cents = paid;
        assert!(matches!(
            data.full_payment_date(),
            Err(AppError::Invalid(_))
        ));
    }
    data.paid_cents = 100_000;
    data.last_payment = None;
    assert!(matches!(
        data.full_payment_date(),
        Err(AppError::Invalid(_))
    ));
}

#[test]
fn receipt_adapter_generates_both_document_types_and_reports_invalid_identity() {
    let mut data = example_receipt_data();
    let paid_on = data.full_payment_date().unwrap();
    let issued_on = paid_on.succ_opt().unwrap();
    let full = data.pdf(paid_on, issued_on, None).unwrap();
    let partial = data
        .pdf(
            paid_on,
            issued_on,
            Some(receipt::PartialSettlement {
                payment_cents: 20_000,
                paid_to_date_cents: 60_000,
            }),
        )
        .unwrap();
    for pdf in [&full, &partial] {
        assert!(pdf.starts_with(b"%PDF-"));
        assert_pdf_fields(
            pdf,
            &[
                "Example landlord",
                "Example owner address",
                "Example tenant",
                "Example tenant address",
                "Example property address",
                "Période : du 01/12/2026 au 31/12/2026",
                "Provision pour charges : 100,00 €",
                "Établi à Example city, le 06/12/2026",
                "DÉMONSTRATION - DOCUMENT FICTIF",
            ],
        );
    }
    assert_pdf_fields(
        &full,
        &[
            "QUITTANCE DE LOYER",
            "Loyer hors charges : 900,00 €",
            "Total reçu : 1000,00 €",
            "Date du dernier paiement : 05/12/2026",
        ],
    );
    assert_pdf_fields(
        &partial,
        &[
            "REÇU DE PAIEMENT PARTIEL",
            "Loyer hors charges dû : 900,00 €",
            "Total attendu : 1000,00 €",
            "Ce versement reçu : 200,00 €",
            "Cumul reçu après ce versement : 600,00 €",
            "Solde après ce versement : 400,00 €",
            "Date du versement : 05/12/2026",
        ],
    );
    data.landlord_address.clear();
    assert!(matches!(
        data.pdf(paid_on, issued_on, None),
        Err(AppError::Invalid(_))
    ));
}

#[tokio::test]
async fn malformed_property_routes_return_not_found_without_database_access() {
    use std::collections::HashMap;
    let pool = closed_pool().await;
    for params in [
        HashMap::new(),
        HashMap::from([("id".into(), "not-a-number".into())]),
        HashMap::from([("id".into(), "-1".into())]),
        HashMap::from([
            ("id".into(), "1".into()),
            ("section".into(), "unknown".into()),
        ]),
    ] {
        assert!(matches!(
            detail(
                State(pool.clone()),
                Path(params),
                Query(PageQuery::default())
            )
            .await,
            Err(AppError::Missing)
        ));
    }
}

fn assert_pdf_fields(pdf: &[u8], fields: &[&str]) {
    receipt::assert_pdf_fields(pdf, fields);
}

#[test]
fn postgres_sqlstates_distinguish_invalid_conflict_unavailable_and_internal() {
    for (code, status) in [
        ("23505", StatusCode::CONFLICT),
        ("23P01", StatusCode::CONFLICT),
        ("23514", StatusCode::BAD_REQUEST),
        ("23503", StatusCode::BAD_REQUEST),
        ("22P02", StatusCode::BAD_REQUEST),
        ("08006", StatusCode::SERVICE_UNAVAILABLE),
        ("57P03", StatusCode::SERVICE_UNAVAILABLE),
        ("42601", StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        assert_eq!(database_error_status(Some(code)), status, "{code}");
    }
    assert_eq!(
        database_error_status(None),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[test]
fn optional_property_measurements_accept_exact_bounds_and_reject_invalid_values() {
    for (value, expected) in [
        ("", ""),
        ("35,25", "35.25"),
        ("0.01", "0.01"),
        ("9999999.99", "9999999.99"),
    ] {
        assert_eq!(valid_surface(value).unwrap(), expected);
    }
    for value in ["-1", "0", "0.001", "10000000", "abc", "1e2"] {
        assert!(valid_surface(value).is_err(), "{value}");
    }
    for value in ["", "1", "2147483647"] {
        assert_eq!(valid_rooms(value).unwrap(), value);
    }
    for value in ["0", "-2", "1.5", "2147483648", "abc"] {
        assert!(valid_rooms(value).is_err(), "{value}");
    }
}

#[tokio::test]
async fn real_router_serves_assets_probes_and_rejects_bad_routes_and_forms() {
    use tower::ServiceExt;
    let app = crate::router(closed_pool().await);
    for (path, status, content_type) in [
        ("/livez", StatusCode::OK, "text/plain"),
        ("/readyz", StatusCode::SERVICE_UNAVAILABLE, ""),
        ("/style.css", StatusCode::OK, "text/css"),
        ("/app.js", StatusCode::OK, "text/javascript"),
        ("/identity-mark.svg", StatusCode::OK, "image/svg+xml"),
        ("/unknown", StatusCode::NOT_FOUND, ""),
        ("/properties/not-an-id", StatusCode::NOT_FOUND, ""),
        ("/properties/1/unknown", StatusCode::NOT_FOUND, ""),
        ("/rent/not-an-id", StatusCode::BAD_REQUEST, ""),
        ("/payments", StatusCode::METHOD_NOT_ALLOWED, ""),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(header::HOST, "localhost:8080")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{path}");
        if !content_type.is_empty() {
            assert!(
                response.headers()[header::CONTENT_TYPE]
                    .to_str()
                    .unwrap()
                    .starts_with(content_type),
                "{path}"
            );
            assert!(
                !axum::body::to_bytes(response.into_body(), 1_000_000)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
    for (path, fields, status) in [
        (
            "/settings",
            "name=&address=&email=&phone=",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/settings",
            "name=Example&address=&email=&phone=&profile_version=new",
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "/payments",
            "due_id=1&amount=no&external_reference=TEST&received_on=2025-01-05",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/payments",
            "due_id=1&received_on=invalid",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header(header::HOST, "localhost:8080")
                    .header(header::ORIGIN, "http://localhost:8080")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(fields))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{path}: {fields}");
        let body = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("id=\"form-error\""));
        assert!(html.contains("/style.css"));
        if status.is_server_error() {
            assert!(html.contains("Résultat à vérifier"));
            assert!(!html.contains("Opération non enregistrée"));
            assert!(!html.contains("<form"));
        }
    }
}

#[test]
fn legacy_due_warns_only_before_issuing_new_document() {
    let mut page = example_page();
    page.section = "due".into();
    assert!(
        !page
            .render()
            .unwrap()
            .contains("Mode des charges non historisé")
    );
    page.dues[0].charge_type_known = false;
    assert!(
        page.render()
            .unwrap()
            .contains("Mode des charges non historisé")
    );
    page.dues[0].issued = true;
    assert!(
        !page
            .render()
            .unwrap()
            .contains("Mode des charges non historisé")
    );
}

#[tokio::test]
async fn ledger_routes_report_unavailable_storage_without_acknowledging_writes() {
    use tower::ServiceExt;
    let app = crate::router(closed_pool().await);
    for (path, body) in [
        ("/", None),
        ("/properties/1", None),
        ("/rent/1", None),
        ("/receipts/1", None),
        ("/payment-receipts/1", None),
        ("/receipts/1", Some("")),
        ("/payment-receipts/1", Some("")),
        (
            "/properties",
            Some("id=0&label=Test&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal"),
        ),
        (
            "/properties",
            Some(
                "id=1&label=Test&address=Test&kind=Studio&rooms=1&surface=30&ownership=sci&use_profile=false&landlord_name=Test&landlord_address=Test&property_version=123",
            ),
        ),
        (
            "/leases",
            Some(
                "id=1&property_id=1&tenant_name=Example&tenant_email=&kind=empty&charge_type=flat&due_day=1&deposit=900&rent=900&charges=100&start_on=2024-01-01&end_on=2024-02-01&retire_unpaid=true",
            ),
        ),
        (
            "/partial",
            Some(
                "lease_id=1&start=2024-01-01&end=2024-01-10&due_on=2024-01-01&rent=10&charges=0&charge_type=flat",
            ),
        ),
        (
            "/payments",
            Some("due_id=1&amount=100&received_on=2024-01-01&external_reference=TEST"),
        ),
        (
            "/payments/1/corrections",
            Some("due_id=1&revision=0&kind=transfer&target=2&reason=Test"),
        ),
        (
            "/payments/1/corrections",
            Some("due_id=1&revision=0&kind=reverse&reason=Test"),
        ),
        (
            "/rent/1/identity",
            Some(
                "ownership=personal&tenant_name=Example&tenant_address=Test&rental_address=Test&owner_name=Owner&owner_address=Test",
            ),
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(if body.is_some() { "POST" } else { "GET" })
                    .uri(path)
                    .header(header::HOST, "localhost:8080")
                    .header(header::ORIGIN, "http://localhost:8080")
                    .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body.unwrap_or_default()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
    }
}

#[test]
fn historical_review_suppresses_issuance_and_escapes_party_names() {
    let mut page = example_page();
    page.section = "due".into();
    page.review.draft = Some(corrections::Identity {
        tenant_name: "<Example>".into(),
        ..Default::default()
    });
    let html = page.render().unwrap();
    assert!(html.contains("/rent/12/identity"));
    assert!(!html.contains("<Example>"));
    assert!(!html.contains("Générer le reçu"));
    page.dues[0].paid = page.dues[0].expected;
    assert!(
        !page
            .render()
            .unwrap()
            .contains("action=\"/receipts/12?version=")
    );
    page.review.draft = None;
    assert!(
        page.render()
            .unwrap()
            .contains("action=\"/receipts/12?version=")
    );
}

#[test]
fn lists_bound_results_preserve_filter_context_and_encode_search() {
    let mut page = example_page();
    let base = page.dues[0].clone();
    let mut many: Vec<Due> = (1..=25).map(|id| Due { id, ..base.clone() }).collect();
    let window = paginate_rents(&mut many, 2);
    assert_eq!(
        (
            window.current,
            window.pages,
            window.first,
            window.last,
            window.total
        ),
        (2, 3, 11, 20, 25)
    );
    assert_eq!(many.len(), 10);
    assert_eq!(many[0].id, 11);
    page.section = "rent".into();
    page.month_filter = String::new();
    page.filter = "late".into();
    page.browse.property_id = 1;
    page.browse.pagination = window;
    let html = page.render().unwrap();
    assert_eq!(
        page.page_url(3),
        "/rent?month=&filter=late&property=1&page=3"
    );
    assert!(html.contains("page=3") && html.contains("Suivant"));
    assert!(html.contains("Tout l’historique"));
    assert_eq!(
        page.due_url(12, "#payment-form"),
        "/rent/12?from=rent&month=&filter=late&property=1&page=2#payment-form"
    );
    page.section = "documents".into();
    page.browse.search = "Érable & Cie".into();
    page.browse.document_type = "quittance".into();
    assert!(page.page_url(2).contains("search=%C3%89rable%20%26%20Cie"));
}

#[test]
fn mixed_document_pages_are_bounded_and_filter_by_period_type_and_literal_search() {
    let sample = example_page();
    let mut dues: Vec<_> = (1..=12)
        .map(|id| Due {
            id,
            issued: true,
            ..sample.dues[0].clone()
        })
        .collect();
    let mut receipts = vec![sample.payments[0].clone()];
    let window = paginate_documents(
        &mut dues,
        &mut receipts,
        Some(sample.dues[0].period_start),
        "all",
        "EXAMPLE",
        1,
    );
    assert_eq!(window.total, 13);
    assert_eq!(dues.len() + receipts.len(), 10);
    let mut dues = vec![sample.dues[0].clone()];
    let mut receipts = vec![sample.payments[0].clone()];
    let only_receipt = paginate_documents(
        &mut dues,
        &mut receipts,
        None,
        "receipt",
        "example tenant",
        usize::MAX,
    );
    assert_eq!(only_receipt.current, 1);
    assert_eq!(only_receipt.total, 1);
    assert!(dues.is_empty());
    assert_eq!(receipts.len(), 1);
}

#[test]
fn dashboard_orders_oldest_late_items_before_vacancy_and_exposes_overflow_and_identity_review() {
    let mut page = example_page();
    let mut paid = page.dues[0].clone();
    paid.id = 42;
    paid.paid = paid.expected;
    page.tasks.push(paid.clone());
    page.browse.identity_pending.insert(paid.id);
    page.properties.push(Property {
        id: 2,
        label: "Vacant example".into(),
        ..Property::default()
    });
    let dashboard = page.render().unwrap();
    assert!(
        dashboard.find("Older outstanding property").unwrap()
            < dashboard
                .find("Loyer en retard · Example property")
                .unwrap()
    );
    assert!(
        dashboard
            .find("Loyer en retard · Example property")
            .unwrap()
            < dashboard.find("Voir toutes les actions").unwrap()
    );
    assert!(dashboard.contains("Voir toutes les actions (5)"));
    assert!(dashboard.contains("/rent/42#identity-review"));
    assert!(dashboard.contains("Vacant example"));
    page.dues = vec![paid];
    page.section = "rent".into();
    let rent = page.render().unwrap();
    assert!(rent.contains("#identity-review"));
    assert!(rent.contains("Vérifier les coordonnées"));
    assert!(!rent.contains("#receipt-action"));
}

#[tokio::test]
async fn failed_form_server_response_does_not_invite_replay() {
    use axum::{Router, http::Method, middleware, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tower::ServiceExt;

    let calls = Arc::new(AtomicUsize::new(0));
    let internal = {
        let calls = calls.clone();
        move || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                AppError::Database(sqlx::Error::Protocol(
                    "fictional private database detail".into(),
                ))
            }
        }
    };
    let unavailable = {
        let calls = calls.clone();
        move || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                AppError::Database(sqlx::Error::PoolClosed)
            }
        }
    };
    let app = Router::new()
        .route("/settings", post(internal))
        .route("/payments", post(unavailable))
        .layer(middleware::from_fn_with_state(
            closed_pool().await,
            recover_forms,
        ))
        .layer(middleware::from_fn(local_only));
    let request = |path: &str, host: &str, origin: &str, body: String| {
        Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap()
    };
    for (path, status) in [
        ("/settings", StatusCode::INTERNAL_SERVER_ERROR),
        ("/payments", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = app
            .clone()
            .oneshot(request(
                path,
                "localhost:8080",
                "http://localhost:8080",
                "name=FICTIVE_PRIVATE_DRAFT&due_id=1".into(),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        let body = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("Résultat à vérifier"));
        assert!(!html.contains("<form"));
        assert!(!html.contains("FICTIVE_PRIVATE_DRAFT"));
        assert!(!html.contains("fictional private database detail"));
        assert!(!html.contains("Opération non enregistrée"));
    }
    for (host, origin) in [
        ("other.invalid", "http://other.invalid"),
        ("localhost:8080", "http://other.invalid"),
    ] {
        let response = app
            .clone()
            .oneshot(request("/settings", host, origin, "name=Fictif".into()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let response = app
        .oneshot(request(
            "/settings",
            "localhost:8080",
            "http://localhost:8080",
            "x".repeat(2 * 1024 * 1024 + 1),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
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

#[test]
fn full_receipt_delivery_tasks_distinguish_new_pending_and_historical_unknown() {
    let mut page = example_page();
    let d = &mut page.dues[0];
    d.paid = d.expected;
    assert!(d.needs_action(&page.today));
    d.issued = true;
    assert!(!d.needs_action(&page.today));
    d.delivery_tracked = true;
    assert!(d.needs_action(&page.today));
    d.delivered = page.today.to_string();
    assert!(!d.needs_action(&page.today));
    let p = &mut page.payments[0];
    p.receipt_issued = true;
    assert!(!p.needs_delivery());
    p.delivery_tracked = true;
    assert!(p.needs_delivery());
    p.reconciliation_required = true;
    assert!(!p.needs_delivery());
    p.reconciliation_required = false;
    p.final_receipt_issued = true;
    assert!(!p.needs_delivery());
    p.final_receipt_issued = false;
    p.delivered = page.today.to_string();
    assert!(!p.needs_delivery());
}

#[test]
fn global_tasks_distinguish_held_periods_and_actual_document_delivery() {
    let mut page = example_page();
    let mut held = page.dues[0].clone();
    held.id = 50;
    held.reconciliation_required = true;
    held.label = "Held example".into();
    let mut resolved = held.clone();
    resolved.id = 51;
    resolved.reconciliation_resolved_on = Some(page.today);
    let mut historical = page.dues[0].clone();
    historical.id = 52;
    historical.paid = historical.expected;
    historical.issued = true;
    let mut voluntary = historical.clone();
    voluntary.id = 53;
    voluntary.delivery_tracked = true;
    page.tasks.extend([held, resolved, historical, voluntary]);
    let tx = &mut page.partial_receipt_tasks[0];
    tx.receipt_issued = true;
    tx.delivery_tracked = true;
    page.browse.identity_pending.insert(tx.due_id);
    let actions = page.action_items();
    assert_eq!(actions.len(), 5);
    assert_eq!(
        actions
            .iter()
            .filter(|a| a.href == "/rent/50#reconciliation")
            .count(),
        1
    );
    assert!(actions.iter().any(|a| a.href == "/rent/53#delivery"));
    assert!(
        actions
            .iter()
            .any(|a| a.href == "/rent/12#payment-delivery-7")
    );
    assert!(
        !actions
            .iter()
            .any(|a| a.href.starts_with("/rent/51") || a.href.starts_with("/rent/52"))
    );
    assert!(!actions.iter().any(|a| a.href == "/rent/50#payment-form"));
}

#[test]
fn incomplete_issue_city_blocks_only_new_document_generation() {
    let mut page = example_page();
    let mut paid = page.dues[0].clone();
    paid.paid = paid.expected;
    page.tasks = vec![paid.clone()];
    page.dues = vec![paid.clone()];
    page.partial_receipt_tasks[0].due_id = 99;
    page.profile.receipt_city.clear();
    let actions = page.action_items();
    assert_eq!(
        actions
            .iter()
            .filter(|a| a.href == "/settings#receipt-city")
            .count(),
        1
    );
    assert!(!actions.iter().any(|a| a.label.starts_with("Générer")));
    assert!(!page.all_actions_resolved());
    assert!(page.render().unwrap().contains("/settings#receipt-city"));

    page.browse.identity_pending.insert(paid.id);
    assert!(
        page.action_items()
            .iter()
            .any(|a| a.href == "/rent/12#identity-review")
    );
    page.browse.identity_pending.clear();
    page.section = "due".into();
    let html = page.render().unwrap();
    assert!(!html.contains("action=\"/receipts/12?version="));
    assert!(!html.contains("action=\"/payment-receipts/7?version="));
    assert!(html.contains("href=\"/settings#receipt-city\""));

    page.profile.receipt_city = "Example city".into();
    page.profile.address.clear();
    page.dues[0].paid = paid.expected;
    // The historical snapshot (including SCI or an explicitly recorded
    // personal owner) is independent of the current personal profile.
    assert!(
        page.render()
            .unwrap()
            .contains("action=\"/receipts/12?version=")
    );

    page.profile.receipt_city.clear();
    page.dues[0].issued = true;
    page.payments[0].receipt_issued = true;
    let issued = page.render().unwrap();
    assert!(issued.contains("href=\"/receipts/12\""));
    assert!(issued.contains("href=\"/payment-receipts/7\""));
    assert!(issued.contains("action=\"/rent/12/request\""));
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

#[test]
fn pending_deposit_task_is_global_and_never_reported_as_a_rent_claim() {
    let mut page = example_page();
    let before = page.action_items().len();
    let deadline = page.today.pred_opt().unwrap();
    page.deposit_tasks.push(compliance::DepositTask {
        id: 123,
        label: "Bien de test".into(),
        tenant_name: "Locataire fictif".into(),
        follow_up: compliance::DepositFollowUp::Repay {
            deadline,
            balance: 12345,
        },
    });
    let actions = page.action_items();
    assert_eq!(actions.len(), before + 1);
    let task = actions
        .iter()
        .find(|task| task.href == "/leases/123/review#review-group-6")
        .unwrap();
    assert_eq!(task.label, "Suivre la restitution");
    assert!(task.detail.contains("123,45 €"));
    assert!(task.title.contains("Dépôt à restituer"));
    page.month_filter = "2024-01".into();
    assert!(
        page.action_items()
            .iter()
            .any(|task| task.href == "/leases/123/review#review-group-6")
    );
}

#[test]
fn unknown_deposit_task_never_claims_money_or_deadline_and_is_global() {
    let mut page = example_page();
    page.tasks.clear();
    page.partial_receipt_tasks.clear();
    assert!(page.all_actions_resolved());
    let keys = page.today.pred_opt().unwrap();
    page.deposit_tasks.push(compliance::DepositTask {
        id: 123,
        label: "Bien fictif".into(),
        tenant_name: "Locataire fictif".into(),
        follow_up: compliance::DepositFollowUp::Verify {
            keys,
            archive: false,
        },
    });
    assert!(!page.all_actions_resolved());
    page.month_filter = "2024-01".into();
    let actions = page.action_items();
    let task = actions
        .iter()
        .find(|task| task.href == "/leases/123/review#review-group-6")
        .unwrap();
    assert_eq!(task.label, "Vérifier le dépôt");
    assert!(task.title.contains("Dépôt à vérifier"));
    assert!(task.detail.contains("clés remises le"));
    assert!(!task.detail.contains('€'));
    assert!(!task.detail.contains("délai"));
    page.deposit_tasks[0].follow_up = compliance::DepositFollowUp::Verify {
        keys,
        archive: true,
    };
    let actions = page.action_items();
    let task = actions
        .iter()
        .find(|task| task.href == "/leases/123/review#review-group-6")
        .unwrap();
    assert!(task.secondary());
    assert!(task.title.contains("Dépôt historique à vérifier"));
}

#[test]
fn document_review_tasks_remain_distinct_from_bank_and_deposit_actions() {
    let mut page = example_page();
    page.tasks.clear();
    page.partial_receipt_tasks.clear();
    assert!(page.all_actions_resolved());

    page.unmatched_credits = 1;
    page.deposit_tasks.push(compliance::DepositTask {
        id: 123,
        label: "Bien fictif".into(),
        tenant_name: "Locataire fictif".into(),
        follow_up: compliance::DepositFollowUp::Verify {
            keys: page.today,
            archive: false,
        },
    });
    page.browse
        .document_reviews
        .push(document_review::ReviewState {
            partial: false,
            id: 456,
            label: "Bien fictif".into(),
            tenant: "Locataire fictif".into(),
            period_start: page.today,
            blocked: false,
            rectification: "rectification_open".into(),
            replacement_pending: false,
        });
    page.month_filter = "2024-01".into();
    assert!(!page.all_actions_resolved());
    assert!(page.document_reviewed(false, 456_i64));
    assert!(!page.document_reviewed(true, 456_i64));
    assert_eq!(page.rectification(false, 456_i64), "rectification_open");
    assert_eq!(page.rectification(false, 789_i64), "");
    let actions = page.action_items();
    assert!(actions.iter().any(|a| a.href == "/bank-credits"));
    assert!(
        actions
            .iter()
            .any(|a| a.href == "/leases/123/review#review-group-6")
    );
    let correction = actions
        .iter()
        .find(|a| a.href == "/documents/quittance/456/correction")
        .unwrap();
    assert_eq!(correction.label, "Suivre la rectification");
    assert!(correction.title.contains("Document à rectifier"));

    page.unmatched_credits = 0;
    page.deposit_tasks.clear();
    assert!(!page.all_actions_resolved());
    page.browse.document_reviews[0].rectification = "rectification_resolved".into();
    page.browse.document_reviews[0].replacement_pending = true;
    let actions = page.action_items();
    let correction = actions
        .iter()
        .find(|a| a.href == "/documents/quittance/456/correction")
        .unwrap();
    assert_eq!(correction.label, "Suivre la remise du rectificatif");
    assert!(correction.title.contains("Rectificatif à remettre"));
    page.browse.document_reviews[0].blocked = true;
    assert!(page.all_actions_resolved());
    assert!(
        !page
            .action_items()
            .iter()
            .any(|a| a.href == "/documents/quittance/456/correction")
    );
    page.browse.document_reviews[0].blocked = false;
    page.browse.document_reviews[0].replacement_pending = false;
    assert!(page.all_actions_resolved());
}

#[tokio::test]
async fn rent_context_only_decorates_known_due_redirects_and_safe_recovery() {
    use axum::{
        Router,
        http::{StatusCode, header},
        middleware,
        routing::post,
    };
    use tower::ServiceExt;
    let app = Router::new()
        .route("/payments", post(|| async { Redirect::to("/rent/12") }))
        .route(
            "/receipts/12",
            post(|| async { Redirect::to("/rent/12#receipt-action") }),
        )
        .route(
            "/payments/7/corrections",
            post(|| async { Redirect::to("/rent/88") }),
        )
        .route(
            "/payment-receipts/7/delivery",
            post(|| async { Redirect::to("https://other.invalid/rent/12") }),
        )
        .route("/settings", post(|| async { Redirect::to("/rent/12") }))
        .route(
            "/rent/12/request",
            post(|| async { AppError::Database(sqlx::Error::PoolClosed) }),
        )
        .layer(middleware::from_fn_with_state(
            closed_pool().await,
            recover_forms,
        ));
    let context = "from=property&month=&filter=late&property=7&page=2";
    let request = |path: &str| {
        Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("due_id=12"))
            .unwrap()
    };
    for (path, expected) in [
        (
            format!("/payments?{context}"),
            format!("/rent/12?{context}"),
        ),
        (
            format!("/receipts/12?version=12%3A1&{context}"),
            format!("/rent/12?{context}#receipt-action"),
        ),
        (
            format!("/payments/7/corrections?{context}"),
            format!("/rent/88?{context}"),
        ),
        (
            format!("/payment-receipts/7/delivery?{context}"),
            "https://other.invalid/rent/12".into(),
        ),
        (format!("/settings?{context}"), "/rent/12".into()),
        (
            "/payments?from=rent&month=2024-99&property=7".into(),
            "/rent/12".into(),
        ),
        (
            "/payments?from=rent&month=2026-%0A1&property=7".into(),
            "/rent/12".into(),
        ),
        (
            "/payments?from=rent&month=2026-%0D1&property=7".into(),
            "/rent/12".into(),
        ),
        (
            "/payments?from=rent&month=2026-%091&property=7".into(),
            "/rent/12".into(),
        ),
        (
            "/payments?from=rent&month=2026-%201&property=7".into(),
            "/rent/12".into(),
        ),
        ("/payments".into(), "/rent/12".into()),
    ] {
        let response = app.clone().oneshot(request(&path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        assert_eq!(
            response.headers().get(header::LOCATION).unwrap(),
            expected.as_str(),
            "{path}"
        );
    }
    let response = app
        .oneshot(request(&format!("/rent/12/request?{context}")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap();
    let html = std::str::from_utf8(&body).unwrap();
    assert!(
        html.contains(
            "/rent/12?from=property&#38;month=&#38;filter=late&#38;property=7&#38;page=2"
        ),
        "{html}"
    );
    assert!(!html.contains("<form"));
}

#[tokio::test]
async fn diagnostics_exclude_request_data_and_error_details() {
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let logs = Capture::default();
    let writer = logs.clone();
    let subscriber = crate::diagnostics(move || writer.clone());
    // Another test may first log this same error on a thread without a subscriber.
    // Keep tracing in multi-dispatch mode so that thread cannot disable our events.
    let _other = tracing::Dispatch::new(tracing_subscriber::registry());
    let _guard = tracing::subscriber::set_default(subscriber);
    tracing::warn!(target: "sqlx::query", "SELECT PrivateSql");
    let app = crate::router(closed_pool().await);
    for (method, path, status) in [
        ("GET", "/livez?name=PrivateQuery", 200),
        ("GET", "/PrivatePath", 404),
        ("POST", "/receipts/987654321?version=PrivateVersion", 503),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("Host", "localhost")
            .header("Origin", "http://localhost")
            .header("Authorization", "Bearer PrivateCredential")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(Body::from("tenant_name=PrivateTenant"))
            .unwrap();
        assert_eq!(app.clone().oneshot(request).await.unwrap().status(), status);
    }
    let database = AppError::Database(sqlx::Error::Protocol("PrivateDatabase".into()));
    assert_eq!(database.into_response().status(), 500);
    let template = AppError::from(askama::Error::Custom("PrivateTemplate".into()));
    assert_eq!(template.into_response().status(), 500);
    let mut data = example_receipt_data();
    data.tenant_name = "PrivateRecipient".into();
    data.landlord_address.clear();
    let date = data.period_end;
    assert!(data.pdf(date, date, None).is_err());
    let output = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(!output.contains("Private"));
    assert!(!output.contains("987654321"));
    for expected in [
        "route=/livez status=200",
        "route=unmatched status=404",
        "route=/receipts/{id} status=503",
        "elapsed_ms=",
        r#"failure="database""#,
        r#"failure="template""#,
        r#"failure="pdf""#,
    ] {
        assert!(output.contains(expected), "Missing {expected}");
    }
}
