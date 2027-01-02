use super::{
    availability::free_windows,
    dues::Due,
    forms,
    pages::{Lease, Page, Payment, month_date},
    properties::Property,
    settings::Profile,
};
use chrono::NaiveDate;
use sqlx::PgPool;

mod http;
mod leases;
mod payments;
mod receipts;
mod rendering;
mod settings;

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

// A closed, lazy pool cannot contact PostgreSQL. Validation must fail before any DB access.
async fn closed_pool() -> PgPool {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgresql://test:test@127.0.0.1:1/test")
        .unwrap();
    pool.close().await;
    pool
}
