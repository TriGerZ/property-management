use super::super::{
    compliance,
    dues::{Due, summarize_dues},
    navigation::paginate_rents,
    pages::{Pending, adjacent_month, month_date},
    properties::Property,
    validation::cents,
};
use super::example_page;
use askama::Template;
use chrono::Datelike;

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
fn rent_shortcuts_follow_the_selected_month_and_property_scope() {
    let mut page = example_page();
    page.section = "rent".into();
    page.filter = "late".into();
    page.month_filter = "2026-12".into();
    page.property.id = 1;
    let html = page.render().unwrap();
    assert!(html.contains("Mois suivant"));
    assert!(html.contains(&format!(
        "/properties/{}/rent?month=2027-01",
        page.property.id
    )));
    assert!(html.contains("Retirer le filtre de statut"));
    assert!(!html.contains("Retirer le filtre de bien"));
    page.previous_month = "0000-12".into();
    assert!(!page.render().unwrap().contains("Mois précédent"));
    page.next_month = "+10000-01".into();
    assert!(!page.render().unwrap().contains("Mois suivant"));

    page.previous_month = "2026-11".into();
    page.next_month = "2027-01".into();
    page.month_filter.clear();
    let history = page.render().unwrap();
    assert!(!history.contains("Mois précédent"));
    assert!(!history.contains("Mois suivant"));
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
    assert!(
        page.render()
            .unwrap()
            .contains("/documents?delivery=pending")
    );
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
