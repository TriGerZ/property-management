//! Read-only evidence for cancelled dues. This route never uses or changes the active ledger.
use super::{Html, Path, PgPool, Result, State, Template};
use chrono::NaiveDate;
use sqlx::FromRow;

#[derive(FromRow)]
struct LeaseHistory {
    property_id: i64,
    tenant_name: String,
    property_label: String,
}

#[derive(FromRow)]
struct Period {
    id: i64,
    tenant_name: String,
    tenant_address: String,
    rental_address: String,
    ownership: String,
    owner_name: Option<String>,
    owner_address: Option<String>,
    identity_confirmed: bool,
    charge_type: Option<String>,
    period_start: NaiveDate,
    period_end: NaiveDate,
    due_on: NaiveDate,
    cancelled_on: NaiveDate,
    rent_cents: i64,
    charges_cents: i64,
    issued: bool,
}

#[derive(FromRow)]
struct OriginalPayment {
    due_id: i64,
    id: i64,
    original_due: Option<i64>,
    received_on: NaiveDate,
    amount_cents: i64,
    external_reference: String,
    issued: bool,
}

#[derive(FromRow)]
struct Revision {
    payment_id: i64,
    from_due: Option<i64>,
    due_id: Option<i64>,
    amount_cents: i64,
    received_on: NaiveDate,
    kind: String,
    reason: String,
    changed_on: NaiveDate,
    refund_on: Option<NaiveDate>,
    refund_cents: Option<i64>,
}

#[derive(Template)]
#[template(path = "financial-history.html")]
struct HistoryPage {
    lease: LeaseHistory,
    periods: Vec<Period>,
    payments: Vec<OriginalPayment>,
    revisions: Vec<Revision>,
    amendments: Vec<super::due_amendments::Audit>,
    request_changes: Vec<super::delivery::RequestChange>,
}

impl HistoryPage {
    fn payments_for(
        &self,
        due_id: impl std::borrow::Borrow<i64>,
    ) -> impl Iterator<Item = &OriginalPayment> {
        let due_id = *due_id.borrow();
        self.payments.iter().filter(move |p| p.due_id == due_id)
    }

    fn revisions_for(
        &self,
        payment_id: impl std::borrow::Borrow<i64>,
    ) -> impl Iterator<Item = &Revision> {
        let payment_id = *payment_id.borrow();
        self.revisions
            .iter()
            .filter(move |r| r.payment_id == payment_id)
    }

    fn amendments_for(
        &self,
        due_id: impl std::borrow::Borrow<i64>,
    ) -> impl Iterator<Item = &super::due_amendments::Audit> {
        let due_id = *due_id.borrow();
        self.amendments.iter().filter(move |a| a.due_id == due_id)
    }

    fn request_changes_for(
        &self,
        due_id: impl std::borrow::Borrow<i64>,
    ) -> impl Iterator<Item = &super::delivery::RequestChange> {
        let due_id = *due_id.borrow();
        self.request_changes
            .iter()
            .filter(move |c| c.due_id == due_id)
    }

    fn recorded<'a>(&self, value: &'a str) -> &'a str {
        if value.trim().is_empty() {
            "Non renseigné"
        } else {
            value
        }
    }

    fn money(&self, cents: impl std::borrow::Borrow<i64>) -> String {
        crate::receipt::money(*cents.borrow())
    }
}

pub async fn history(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Html<String>> {
    let lease = sqlx::query_as(
        "SELECT l.property_id,l.tenant_name,p.label AS property_label
         FROM leases l JOIN properties p ON p.id=l.property_id WHERE l.id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    let periods = sqlx::query_as(
        "SELECT d.id,d.tenant_name,d.tenant_address,d.rental_address,d.ownership,
         d.owner_name,d.owner_address,d.identity_confirmed,d.charge_type,
         d.period_start,d.period_end,d.due_on,d.cancelled_at::date AS cancelled_on,
         d.rent_cents,d.charges_cents,EXISTS(SELECT FROM receipts r WHERE r.due_id=d.id) AS issued
         FROM rent_dues d WHERE d.lease_id=$1 AND d.cancelled_at IS NOT NULL
         ORDER BY d.period_start DESC,d.id",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    // Follow every original payment and all of its revisions, even after its
    // current allocation is zero or points at a different due.
    let payments: Vec<OriginalPayment> = sqlx::query_as(
        "SELECT d.id AS due_id,p.id,p.due_id AS original_due,p.received_on,p.amount_cents,p.external_reference,
         EXISTS(SELECT FROM payment_receipts r WHERE r.payment_id=p.id) AS issued
         FROM rent_dues d JOIN payments p ON p.due_id=d.id OR EXISTS(
           SELECT FROM payment_changes c WHERE c.payment_id=p.id AND (c.from_due=d.id OR c.due_id=d.id))
         WHERE d.lease_id=$1 AND d.cancelled_at IS NOT NULL
         ORDER BY d.id,p.received_on,p.id",
    )
    .bind(id)
    .fetch_all(&pool)
    .await?;
    let ids: Vec<i64> = payments.iter().map(|p| p.id).collect();
    let revisions = sqlx::query_as(
        "SELECT payment_id,from_due,due_id,amount_cents,received_on,kind,reason,
         recorded_at::date AS changed_on,refund_on,refund_cents
         FROM payment_changes WHERE payment_id=ANY($1) ORDER BY id",
    )
    .bind(ids)
    .fetch_all(&pool)
    .await?;
    Ok(Html(
        HistoryPage {
            lease,
            periods,
            payments,
            revisions,
            amendments: super::due_amendments::audits(&pool, None, Some(id)).await?,
            request_changes: super::delivery::request_changes(&pool, None, Some(id)).await?,
        }
        .render()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_history_exposes_archived_terms_and_unconfirmed_parties_read_only() {
        let day = NaiveDate::from_ymd_opt(2024, 1, 10).unwrap();
        let page = HistoryPage {
            lease: LeaseHistory {
                property_id: 1,
                tenant_name: "Current tenant".into(),
                property_label: "Current fictional property".into(),
            },
            periods: vec![
                Period {
                    id: 42,
                    tenant_name: "Archived <tenant>".into(),
                    tenant_address: "Archived <postal>".into(),
                    rental_address: "Archived <rental>".into(),
                    ownership: "sci".into(),
                    owner_name: Some("SCI <fictional>".into()),
                    owner_address: Some("Archived <owner address>".into()),
                    identity_confirmed: true,
                    charge_type: Some("flat".into()),
                    period_start: day,
                    period_end: day.succ_opt().unwrap(),
                    due_on: day,
                    cancelled_on: day.succ_opt().unwrap(),
                    rent_cents: 5000,
                    charges_cents: 1000,
                    issued: false,
                },
                Period {
                    id: 43,
                    tenant_name: "Unconfirmed tenant".into(),
                    tenant_address: "".into(),
                    rental_address: "Unconfirmed flat".into(),
                    ownership: "personal".into(),
                    owner_name: None,
                    owner_address: Some("  ".into()),
                    identity_confirmed: false,
                    charge_type: None,
                    period_start: day,
                    period_end: day.succ_opt().unwrap(),
                    due_on: day,
                    cancelled_on: day.succ_opt().unwrap(),
                    rent_cents: 5000,
                    charges_cents: 1000,
                    issued: false,
                },
            ],
            payments: vec![],
            revisions: vec![],
            amendments: vec![],
            request_changes: vec![],
        };
        let html = page.render().unwrap();
        let (_, archived) = html.split_once("id=\"cancelled-42\"").unwrap();
        let (confirmed, unknown) = archived.split_once("id=\"cancelled-43\"").unwrap();
        for expected in [
            "Mode des charges au retrait",
            "Coordonnées au retrait",
            "Forfait",
            "Coordonnées confirmées",
            "Archived &#60;tenant&#62;",
            "Archived &#60;postal&#62;",
            "Archived &#60;rental&#62;",
            "SCI &#60;fictional&#62;",
            "Archived &#60;owner address&#62;",
            "Date d’exigibilité au retrait",
            "50,00 €",
            "10,00 €",
        ] {
            assert!(confirmed.contains(expected), "{expected}");
        }
        for expected in [
            "Mode historique non renseigné",
            "Coordonnées non confirmées",
            "En propre",
            "Unconfirmed tenant",
            "Unconfirmed flat",
            "Non renseigné",
        ] {
            assert!(unknown.contains(expected), "{expected}");
        }
        assert_eq!(unknown.matches("<dd>Non renseigné</dd>").count(), 3);
        assert!(!unknown.contains("Coordonnées confirmées"));
        assert!(!unknown.contains("Forfait"));
        assert!(!archived.contains("Current tenant"));
        for absent in [
            "Archived <tenant>",
            "Archived <postal>",
            "Archived <rental>",
            "SCI <fictional>",
            "Archived <owner address>",
            "<form",
            "href=\"/receipts/42\"",
            "href=\"/receipts/43\"",
        ] {
            assert!(!html.contains(absent), "{absent}");
        }
    }

    #[test]
    fn retired_history_exposes_initial_credit_and_immutable_revisions_without_forms() {
        let day = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let page = HistoryPage {
            lease: LeaseHistory {
                property_id: 1,
                tenant_name: "Locataire fictif".into(),
                property_label: "Bien fictif".into(),
            },
            periods: vec![Period {
                id: 42,
                tenant_name: "Locataire <fictif>".into(),
                tenant_address: "Adresse fictive".into(),
                rental_address: "Logement fictif".into(),
                ownership: "personal".into(),
                owner_name: Some("Bailleur fictif".into()),
                owner_address: Some("Adresse fictive du bailleur".into()),
                identity_confirmed: true,
                charge_type: Some("provisions".into()),
                period_start: day,
                period_end: day.succ_opt().unwrap(),
                due_on: day,
                cancelled_on: day.succ_opt().unwrap(),
                rent_cents: 5000,
                charges_cents: 1000,
                issued: true,
            }],
            payments: vec![
                OriginalPayment {
                    due_id: 42,
                    id: 7,
                    original_due: Some(42),
                    received_on: day,
                    amount_cents: 5000,
                    external_reference: "Original <fictif>".into(),
                    issued: true,
                },
                OriginalPayment {
                    due_id: 99,
                    id: 8,
                    original_due: Some(99),
                    received_on: day,
                    amount_cents: 2500,
                    external_reference: "Unrelated allocation".into(),
                    issued: false,
                },
            ],
            amendments: vec![],
            request_changes: vec![super::super::delivery::RequestChange {
                due_id: 42,
                old_requested_on: Some(day),
                old_email_agreed: true,
                new_requested_on: None,
                new_email_agreed: true,
                reason: "Mistaken <request>".into(),
                changed_on: day,
            }],
            revisions: vec![
                Revision {
                    payment_id: 7,
                    from_due: Some(42),
                    due_id: Some(43),
                    amount_cents: 5000,
                    received_on: day,
                    kind: "transfer".into(),
                    reason: "Wrong allocation".into(),
                    changed_on: day,
                    refund_on: None,
                    refund_cents: None,
                },
                Revision {
                    payment_id: 7,
                    from_due: Some(43),
                    due_id: Some(43),
                    amount_cents: 0,
                    received_on: day,
                    kind: "refund".into(),
                    reason: "Actual repayment".into(),
                    changed_on: day,
                    refund_on: Some(day),
                    refund_cents: Some(5000),
                },
            ],
        };
        let html = page.render().unwrap();
        for expected in [
            "Archives en lecture seule",
            "Original ",
            "Wrong allocation",
            "Actual repayment",
            "Rectification de la demande de quittance",
            "Demande déclarée le 01/01/2024",
            "Aucune demande enregistrée · Accord pour courriel recueilli",
            "Mistaken ",
            "Remboursement réel déclaré",
            "50,00 € remboursés",
            "href=\"/receipts/42\"",
            "href=\"/payment-receipts/7\"",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
        for absent in [
            "Unrelated allocation",
            "method=\"post\"",
            "Original <fictif>",
            "Mistaken <request>",
        ] {
            assert!(!html.contains(absent), "{absent}");
        }
    }
}
