use super::super::{
    compliance, corrections, delivery, document_review,
    dues::Due,
    http::pdf_download,
    navigation::{self, paginate_documents},
    pages::Payment,
};
use super::example_page;
use askama::Template;
use axum::http::{StatusCode, header};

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
    assert!(html.contains("name=\"delivery\""));
    assert!(html.contains("Remise non renseignée (historique)"));
    assert!(!html.contains("action=\"/receipts/12?version="));
    assert!(!html.contains("action=\"/payment-receipts/7?version="));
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

#[test]
fn rent_filter_and_full_receipt_agree_at_one_cent_boundaries() {
    let mut due = example_page().dues[0].clone();
    for delta in [-1, 0, 1] {
        let (expected, receipt_eligible) =
            crate::ledger::issuance::tests::receipt_eligibility_at_delta(delta);
        due.expected = expected;
        due.paid = due.expected + delta;
        assert_eq!(due.balance(), -delta);
        assert_eq!(due.matches_filter("partial", &due.due_on), delta < 0);
        assert_eq!(due.matches_filter("paid", &due.due_on), delta == 0);
        assert_eq!(due.matches_filter("overpaid", &due.due_on), delta > 0);
        assert_eq!(receipt_eligible, delta == 0);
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
fn pending_delivery_excludes_historical_and_corrected_originals_before_pagination() {
    let page = example_page();
    let mut dues: Vec<_> = (1..=13)
        .map(|id| Due {
            id,
            issued: true,
            paid: page.dues[0].expected,
            delivery_tracked: id != 1,
            reconciliation_required: id == 2,
            ..page.dues[0].clone()
        })
        .collect();
    let mut receipts = vec![Payment {
        payment_id: 3,
        receipt_issued: true,
        delivery_tracked: true,
        ..page.payments[0].clone()
    }];
    let review = document_review::ReviewState {
        partial: false,
        id: 3,
        label: "Fictional property".into(),
        tenant: "Example tenant".into(),
        period_start: page.today,
        blocked: false,
        rectification: "rectification_open".into(),
        replacement_pending: false,
    };
    let mut historical = dues.clone();
    navigation::filter_deliveries(&mut historical, &mut Vec::new(), "historical", &[]);
    assert_eq!(historical.iter().map(|d| d.id).collect::<Vec<_>>(), [1, 2]);
    navigation::filter_deliveries(&mut dues, &mut receipts, "pending", &[review]);
    assert!(dues.iter().all(|d| d.id > 3));
    assert_eq!(
        receipts.len(),
        1,
        "The same numeric ID can name a different receipt"
    );
    let window = paginate_documents(&mut dues, &mut receipts, None, "all", "", 2);
    assert_eq!(
        (window.total, window.current, dues.len() + receipts.len()),
        (11, 2, 1)
    );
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
