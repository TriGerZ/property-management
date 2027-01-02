use super::*;
use crate::receipt::assert_pdf_fields;
use chrono::Datelike;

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

// Cross-layer unit tests exercise the real adapter without exposing row fields
// or receipt methods to HTTP production code.
pub(crate) fn receipt_eligibility_at_delta(delta: i64) -> (i64, bool) {
    let mut data = example_receipt_data();
    let expected = data.rent_cents + data.charges_cents;
    data.paid_cents = expected + delta;
    (expected, data.full_payment_date().is_ok())
}

pub(crate) fn invalid_receipt_pdf_for_diagnostics() -> Result<Vec<u8>> {
    let mut data = example_receipt_data();
    data.tenant_name = "PrivateRecipient".into();
    data.landlord_address.clear();
    let date = data.period_end;
    data.pdf(date, date, None)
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
        Err(LedgerError::ManualPartialReceiptRequired)
    ));
    // A final receipt or non-partial settlement still uses the existing
    // ineligibility reason. Archive retry bypasses validation in the route,
    // exercised by the real backend integration test.
    assert!(matches!(
        credit.validate_new_receipt(true),
        Err(LedgerError::PartialReceiptUnavailable)
    ));
    credit.receipt_eligible = false;
    assert!(matches!(
        credit.validate_new_receipt(false),
        Err(LedgerError::PartialReceiptUnavailable)
    ));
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
            Err(LedgerError::NotFullySettled)
        ));
    }
    data.paid_cents = 100_000;
    data.last_payment = None;
    assert!(matches!(
        data.full_payment_date(),
        Err(LedgerError::MissingPaymentDate)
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
        Err(LedgerError::PdfRendering(_))
    ));
}
