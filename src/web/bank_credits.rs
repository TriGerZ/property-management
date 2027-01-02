//! Record actual credits independently of rent allocation; retain one reference.
use super::{
    AppError, Form, Html, NaiveDate, Path, PgPool, Redirect, Result, State, Template, cents,
    corrections, forms::Draft, lock_due, required,
};
use crate::ledger::{DueId, PaymentId};
use serde::Deserialize;
use sqlx::{FromRow, PgConnection};

#[derive(Default, Deserialize)]
#[serde(default)]
struct BankEvidence {
    bank_source: String,
    bank_ownership: String,
    bank_owner_name: String,
    bank_owner_address: String,
}

struct Evidence<'a> {
    source: &'a str,
    owner: Option<(&'a str, &'a str, &'a str)>,
}

impl BankEvidence {
    fn validate(&self) -> Result<Evidence<'_>> {
        let source = required(&self.bank_source)?;
        let owner = match self.bank_ownership.as_str() {
            "" if self.bank_owner_name.trim().is_empty()
                && self.bank_owner_address.trim().is_empty() =>
            {
                None
            }
            "personal" | "sci" => Some((
                self.bank_ownership.as_str(),
                required(&self.bank_owner_name)?,
                required(&self.bank_owner_address)?,
            )),
            _ => {
                return Err(AppError::Invalid(
                    "Détention du compte inconnue : laissez les coordonnées vides ou confirmez le bailleur.",
                ));
            }
        };
        Ok(Evidence { source, owner })
    }
}

#[derive(Deserialize)]
pub struct CreditForm {
    external_reference: String,
    received_on: NaiveDate,
    amount: String,
    #[serde(flatten)]
    evidence: BankEvidence,
}

fn positive_credit(amount: &str, date: NaiveDate, today: NaiveDate) -> Result<i64> {
    let amount = cents(amount)?;
    if amount == 0 || date > today {
        return Err(AppError::Invalid(
            "Vérifiez le montant et la date réelle du crédit.",
        ));
    }
    Ok(amount)
}

pub async fn create(State(pool): State<PgPool>, Form(f): Form<CreditForm>) -> Result<Redirect> {
    let today = sqlx::query_scalar("SELECT current_date")
        .fetch_one(&pool)
        .await?;
    let amount = positive_credit(&f.amount, f.received_on, today)?;
    let reference = required(&f.external_reference)?;
    let evidence = f.evidence.validate()?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO payments(external_reference,received_on,amount_cents,bank_source,
           bank_ownership,bank_owner_name,bank_owner_address)
         VALUES($1,$2,$3,$4,$5,$6,$7)
         ON CONFLICT(external_reference) DO NOTHING RETURNING id",
    )
    .bind(reference)
    .bind(f.received_on)
    .bind(amount)
    .bind(evidence.source)
    .bind(evidence.owner.map(|o| o.0))
    .bind(evidence.owner.map(|o| o.1))
    .bind(evidence.owner.map(|o| o.2))
    .fetch_optional(&pool)
    .await?
    .ok_or(AppError::DuplicatePaymentReference)?;
    Ok(Redirect::to(&format!("/bank-credits#credit-{id}")))
}

#[derive(FromRow)]
struct Credit {
    id: i64,
    external_reference: String,
    original_date: NaiveDate,
    original_amount: i64,
    original_source: Option<String>,
    original_ownership: Option<String>,
    original_owner_name: Option<String>,
    original_owner_address: Option<String>,
    due_id: Option<i64>,
    received_on: NaiveDate,
    amount_cents: i64,
    revision: i64,
    bank_source: Option<String>,
    bank_ownership: Option<String>,
    bank_owner_name: Option<String>,
    bank_owner_address: Option<String>,
    verified_ownership: Option<String>,
    verified_owner_name: Option<String>,
    verified_owner_address: Option<String>,
    last_kind: String,
    active_due: bool,
    lease_id: Option<i64>,
}

impl Credit {
    fn pending(&self) -> bool {
        self.due_id.is_none() && self.amount_cents > 0
    }

    fn source(&self) -> &str {
        self.bank_source.as_deref().unwrap_or_default()
    }

    fn ownership(&self) -> &str {
        self.bank_ownership.as_deref().unwrap_or_default()
    }

    fn owner_name(&self) -> &str {
        self.bank_owner_name.as_deref().unwrap_or_default()
    }

    fn owner_address(&self) -> &str {
        self.bank_owner_address.as_deref().unwrap_or_default()
    }

    fn owner_matches(&self, target: &Target) -> bool {
        let owner = (
            target.ownership.as_str(),
            target.owner_name.as_str(),
            target.owner_address.as_str(),
        );
        let declared_matches = self
            .bank_ownership
            .as_deref()
            .is_none_or(|ownership| (ownership, self.owner_name(), self.owner_address()) == owner);
        !self.source().is_empty() && declared_matches && self.verified_owner_matches(owner)
    }

    fn verified_owner_matches(&self, owner: (&str, &str, &str)) -> bool {
        self.verified_ownership.as_deref().is_none_or(|ownership| {
            (
                ownership,
                self.verified_owner_name.as_deref().unwrap_or_default(),
                self.verified_owner_address.as_deref().unwrap_or_default(),
            ) == owner
        })
    }
}

const CREDIT_QUERY: &str = "SELECT c.*,d.cancelled_at IS NULL AND d.id IS NOT NULL AS active_due,
    d.lease_id FROM bank_credit_states c LEFT JOIN rent_dues d ON d.id=c.due_id
    WHERE ($1::bigint IS NULL OR c.id=$1)
    ORDER BY (c.due_id IS NULL AND c.amount_cents>0) DESC,c.received_on DESC,c.id DESC";

#[derive(FromRow)]
struct Target {
    id: i64,
    version: String,
    label: String,
    tenant_name: String,
    period_start: NaiveDate,
    period_end: NaiveDate,
    balance: i64,
    ownership: String,
    owner_name: String,
    owner_address: String,
}

impl Target {
    fn reference(&self) -> String {
        format!("{}:{}", self.version, self.balance)
    }

    fn verification(&self) -> super::TargetVerification {
        super::TargetVerification::new(
            self.id,
            (self.period_start, self.period_end),
            crate::receipt::money(self.balance),
            (&self.label, &self.tenant_name),
            (&self.ownership, &self.owner_name, &self.owner_address),
        )
    }
}

const TARGET_QUERY: &str = concat!(
    "SELECT d.id,",
    super::due_amendments::due_version_sql!(),
    " AS version,l.label,l.tenant_name,
    l.period_start,l.period_end,l.expected-l.paid AS balance,
    d.ownership,d.owner_name,d.owner_address
    FROM rent_dues d JOIN rent_ledger l ON d.id=l.id
    WHERE d.identity_confirmed AND trim(coalesce(d.owner_name,''))<>''
        AND trim(coalesce(d.owner_address,''))<>'' AND NOT l.issued
        AND NOT d.reconciliation_required AND l.paid<l.expected
        AND ($1::bigint IS NULL OR d.id=$1)
    ORDER BY l.period_start DESC,l.id"
);

#[derive(FromRow)]
struct Change {
    payment_id: i64,
    kind: String,
    from_due: Option<i64>,
    due_id: Option<i64>,
    amount_cents: i64,
    received_on: NaiveDate,
    reason: String,
    changed_on: NaiveDate,
    bank_source: Option<String>,
    bank_ownership: Option<String>,
    bank_owner_name: Option<String>,
    bank_owner_address: Option<String>,
    refund_on: Option<NaiveDate>,
    refund_cents: Option<i64>,
}

#[derive(Template)]
#[template(path = "bank-credits.html")]
struct CreditsPage {
    credits: Vec<Credit>,
    targets: Vec<Target>,
    changes: Vec<Change>,
    today: NaiveDate,
    demo: bool,
    draft: Draft,
}

impl CreditsPage {
    fn money(&self, cents: impl std::borrow::Borrow<i64>) -> String {
        crate::receipt::money(*cents.borrow())
    }

    fn amount_input(&self, cents: impl std::borrow::Borrow<i64>) -> String {
        let cents = *cents.borrow();
        format!("{},{:02}", cents / 100, cents % 100)
    }

    fn targets_for<'a>(&'a self, credit: &'a Credit) -> impl Iterator<Item = &'a Target> {
        self.targets.iter().filter(move |t| credit.owner_matches(t))
    }

    fn has_target(&self, credit: &Credit) -> bool {
        self.targets_for(credit).next().is_some()
    }

    fn has_selected_target(&self, credit: &Credit, reference: &str) -> bool {
        self.targets_for(credit)
            .any(|target| target.reference() == reference)
    }

    fn changes_for(&self, id: impl std::borrow::Borrow<i64>) -> impl Iterator<Item = &Change> {
        let id = *id.borrow();
        self.changes.iter().filter(move |c| c.payment_id == id)
    }

    fn retained(
        &self,
        id: impl std::borrow::Borrow<i64>,
        revision: impl std::borrow::Borrow<i64>,
        kind: &str,
    ) -> bool {
        self.draft.matches("bank_action", id)
            && self.draft.value("revision", "") == revision.borrow().to_string()
            && self.draft.value("kind", "") == kind
    }
}

pub async fn page(State(pool): State<PgPool>) -> Result<Html<String>> {
    page_with_draft(pool, Draft::default()).await
}

pub(super) async fn page_with_draft(pool: PgPool, draft: Draft) -> Result<Html<String>> {
    let (today, demo) = sqlx::query_as("SELECT current_date,current_database()='portfolio_demo'")
        .fetch_one(&pool)
        .await?;
    let credits = sqlx::query_as(CREDIT_QUERY)
        .bind(None::<i64>)
        .fetch_all(&pool)
        .await?;
    let targets = sqlx::query_as(TARGET_QUERY)
        .bind(None::<i64>)
        .fetch_all(&pool)
        .await?;
    let changes = sqlx::query_as(
        "SELECT c.payment_id,c.kind,c.from_due,c.due_id,c.amount_cents,c.received_on,c.reason,
            c.recorded_at::date AS changed_on,c.bank_source,c.bank_ownership,c.bank_owner_name,c.bank_owner_address,c.refund_on,c.refund_cents
         FROM payment_changes c JOIN payments p ON p.id=c.payment_id
         JOIN bank_credit_states b ON b.id=p.id ORDER BY c.id",
    )
    .fetch_all(&pool).await?;
    Ok(Html(
        CreditsPage {
            credits,
            targets,
            changes,
            today,
            demo,
            draft,
        }
        .render()?,
    ))
}

pub(super) async fn pending_count(pool: &PgPool) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM bank_credit_states WHERE due_id IS NULL AND amount_cents>0",
    )
    .fetch_one(pool)
    .await?)
}

#[derive(Deserialize)]
pub struct ActionForm {
    revision: i64,
    kind: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    confirm_owner: String,
    reason: String,
    #[serde(default)]
    amount: String,
    #[serde(default)]
    received_on: String,
    #[serde(flatten)]
    evidence: BankEvidence,
}

async fn lock_credit(db: &mut PgConnection, id: i64, revision: i64) -> Result<Credit> {
    sqlx::query("SELECT id FROM payments WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or(AppError::Missing)?;
    // Read the latest state in a new statement after waiting for the row lock.
    let credit: Credit = sqlx::query_as(CREDIT_QUERY)
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or(AppError::Missing)?;
    if !credit.pending() || credit.revision != revision {
        return Err(AppError::Invalid(
            "Ce crédit a déjà été modifié. Rechargez la page.",
        ));
    }
    Ok(credit)
}

fn target_id(reference: &str) -> Result<i64> {
    reference
        .split(':')
        .next()
        .and_then(|v| v.parse().ok())
        .filter(|id| *id > 0)
        .ok_or(AppError::Invalid("Choisissez une échéance disponible."))
}

pub async fn action(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<ActionForm>,
) -> Result<Redirect> {
    let reason = required(&f.reason)?;
    let mut tx = pool.begin().await?;
    // A match must lock the destination before the bank credit, matching
    // allocation corrections and preventing a due/payment lock cycle.
    let target_due = if f.kind == "allocate" {
        let target = target_id(&f.target)?;
        if lock_due(&mut tx, DueId(target)).await? {
            return Err(AppError::Invalid(
                "Quittance déjà émise ; laissez le crédit non rapproché.",
            ));
        }
        Some(target)
    } else {
        None
    };
    let credit = lock_credit(&mut tx, id, f.revision).await?;
    let today: NaiveDate = sqlx::query_scalar("SELECT current_date")
        .fetch_one(&mut *tx)
        .await?;
    match f.kind.as_str() {
        "allocate" => {
            if f.confirm_owner != "yes" {
                return Err(AppError::Invalid(
                    "Confirmez le compte encaissant et l’échéance avec votre relevé bancaire.",
                ));
            }
            let target = target_due.ok_or(AppError::Invalid("Échéance invalide."))?;
            if credit.source().is_empty() {
                return Err(AppError::Invalid(
                    "Renseignez d’abord la source bancaire réelle de ce versement.",
                ));
            }
            let target: Target = sqlx::query_as(TARGET_QUERY)
                .bind(target)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(AppError::Invalid(
                    "Échéance indisponible. Vérifiez le solde et les coordonnées historiques.",
                ))?;
            if !credit.owner_matches(&target) || target.reference() != f.target {
                return Err(AppError::Invalid(
                    "Vérifiez le bailleur et le nouveau solde de l’échéance. Rechargez la page.",
                ));
            }
            // Never change a prefix attested by an archived partial receipt.
            corrections::protect_history(
                &mut tx,
                DueId(target.id),
                credit.received_on,
                PaymentId(id),
            )
            .await?;
            sqlx::query("INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason,
                 bank_ownership,bank_owner_name,bank_owner_address) VALUES($1,NULL,$2,$3,$4,'allocate',$5,$6,$7,$8)")
                .bind(id).bind(target.id).bind(credit.amount_cents).bind(credit.received_on).bind(reason)
                .bind(&target.ownership).bind(&target.owner_name).bind(&target.owner_address)
                .execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(Redirect::to(&format!("/rent/{}#payment-{id}", target.id)))
        }
        "correct" => {
            let date = f
                .received_on
                .parse()
                .map_err(|_| AppError::Invalid("Date de réception invalide."))?;
            let amount = positive_credit(&f.amount, date, today)?;
            let evidence = f.evidence.validate()?;
            if evidence
                .owner
                .is_some_and(|owner| !credit.verified_owner_matches(owner))
            {
                return Err(AppError::Invalid(
                    "Le compte vérifié lors du rapprochement ne peut pas être remplacé par un autre bailleur.",
                ));
            }
            let old_owner = credit
                .bank_ownership
                .as_deref()
                .map(|ownership| (ownership, credit.owner_name(), credit.owner_address()));
            if (amount, date, evidence.source, evidence.owner)
                == (
                    credit.amount_cents,
                    credit.received_on,
                    credit.source(),
                    old_owner,
                )
            {
                return Err(AppError::Invalid("Aucune modification de la saisie."));
            }
            sqlx::query("INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason,
                bank_source,bank_ownership,bank_owner_name,bank_owner_address) VALUES($1,NULL,NULL,$2,$3,'correct',$4,$5,$6,$7,$8)")
                .bind(id).bind(amount).bind(date).bind(reason).bind(evidence.source)
                .bind(evidence.owner.map(|o| o.0)).bind(evidence.owner.map(|o| o.1)).bind(evidence.owner.map(|o| o.2))
                .execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(Redirect::to(&format!("/bank-credits#credit-{id}")))
        }
        "reverse" => {
            sqlx::query("INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason)
                VALUES($1,NULL,NULL,0,$2,'reverse',$3)")
                .bind(id).bind(credit.received_on).bind(reason).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok(Redirect::to(&format!("/bank-credits#credit-{id}")))
        }
        _ => Err(AppError::Invalid("Action inconnue.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_credit(
        id: i64,
        ownership: Option<&str>,
        due_id: Option<i64>,
        amount: i64,
    ) -> Credit {
        let day = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        Credit {
            id,
            external_reference: format!("Credit-{id}"),
            original_date: day,
            original_amount: 1000,
            original_source: Some("Fictitious account".into()),
            original_ownership: ownership.map(str::to_owned),
            original_owner_name: ownership.map(|_| "Owner".into()),
            original_owner_address: ownership.map(|_| "Address".into()),
            due_id,
            received_on: day,
            amount_cents: amount,
            revision: 0,
            bank_source: Some("Fictitious account".into()),
            bank_ownership: ownership.map(str::to_owned),
            bank_owner_name: ownership.map(|_| "Owner".into()),
            bank_owner_address: ownership.map(|_| "Address".into()),
            verified_ownership: due_id.map(|_| "personal".into()),
            verified_owner_name: due_id.map(|_| "Verified owner".into()),
            verified_owner_address: due_id.map(|_| "Verified address".into()),
            last_kind: if amount == 0 {
                "reverse".into()
            } else if due_id.is_some() {
                "allocate".into()
            } else {
                String::new()
            },
            active_due: due_id.is_some(),
            lease_id: Some(5),
        }
    }

    fn example_target(id: i64, ownership: &str, owner: &str) -> Target {
        let day = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        Target {
            id,
            version: format!("{id}:123:0:0"),
            label: format!("Target-{id}"),
            tenant_name: "Fictitious tenant".into(),
            period_start: day,
            period_end: NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
            balance: 10000,
            ownership: ownership.into(),
            owner_name: owner.into(),
            owner_address: "Address".into(),
        }
    }

    #[test]
    fn owner_matching_and_snapshot_references_are_explicit() {
        let known = example_credit(1, Some("personal"), None, 1000);
        let unknown = example_credit(2, None, None, 1000);
        let correct = example_target(3, "personal", "Owner");
        let wrong_entity = example_target(4, "sci", "Owner");
        let wrong_owner = example_target(5, "personal", "Other");
        assert!(known.owner_matches(&correct));
        assert!(!known.owner_matches(&wrong_entity));
        assert!(!known.owner_matches(&wrong_owner));
        assert!(unknown.owner_matches(&wrong_entity));
        assert!(unknown.pending());
        assert!(!example_credit(3, None, Some(3), 1000).pending());
        assert!(!example_credit(3, None, None, 0).pending());
        assert_eq!(correct.reference(), "3:123:0:0:10000");
        assert_eq!(target_id(&correct.reference()).unwrap(), 3);
        assert!(target_id("invalid").is_err());
        assert!(target_id("0:123:10000").is_err());
    }

    #[test]
    fn released_credit_retains_verified_owner_and_requires_actual_bank_source() {
        let target = example_target(1, "personal", "Owner");
        let mut released = example_credit(2, None, None, 1000);
        released.original_source = None;
        released.bank_source = None;
        assert!(released.pending());
        assert!(!released.owner_matches(&target));
        released.bank_source = Some("Reviewed statement".into());
        assert!(released.owner_matches(&target));
        released.verified_ownership = Some("personal".into());
        released.verified_owner_name = Some("Owner".into());
        released.verified_owner_address = Some("Address".into());
        assert!(released.owner_matches(&target));
        assert!(!released.owner_matches(&example_target(3, "sci", "Other")));
        assert!(!released.verified_owner_matches(("sci", "Other", "Address")));
    }

    #[test]
    fn unmatched_credit_page_distinguishes_cash_from_allocation_and_escapes_text() {
        let mut known = example_credit(1, Some("personal"), None, 1000);
        known.external_reference = "FICTIVE <reference>".into();
        let day = known.received_on;
        let page = CreditsPage {
            credits: vec![
                known,
                example_credit(2, None, Some(10), 1000),
                example_credit(3, None, None, 0),
            ],
            targets: vec![
                example_target(3, "personal", "Owner"),
                example_target(4, "sci", "Owner"),
            ],
            changes: vec![Change {
                payment_id: 2,
                kind: "allocate".into(),
                from_due: None,
                due_id: Some(10),
                amount_cents: 1000,
                received_on: day,
                reason: "Verified statement".into(),
                changed_on: day,
                bank_source: None,
                bank_ownership: Some("sci".into()),
                bank_owner_name: Some("Owner".into()),
                bank_owner_address: Some("Address".into()),
                refund_on: None,
                refund_cents: None,
            }],
            today: day,
            demo: true,
            draft: Draft::default(),
        };
        let html = page.render().unwrap();
        assert!(html.contains("À rapprocher"));
        assert!(html.contains("Rapprochement enregistré"));
        assert!(html.contains("Saisie annulée"));
        assert!(html.contains("Verified statement"));
        assert!(html.contains("Verified owner"));
        assert!(html.contains("Target-3"));
        assert!(!html.contains("Target-4"));
        assert!(html.contains("name=\"confirm_owner\""));
        assert!(
            html.contains("FICTIVE &lt;reference&gt;")
                || html.contains("FICTIVE &#60;reference&#62;")
        );
        assert!(!html.contains("FICTIVE <reference>"));
        assert_eq!(page.amount_input(1025), "10,25");
        assert!(page.has_target(&page.credits[0]));
    }

    #[test]
    fn recovered_allocation_confirmation_is_bound_to_the_current_target() {
        let credit = example_credit(1, Some("personal"), None, 1000);
        let target = example_target(3, "personal", "Owner");
        let reference = target.reference();
        let mut page = CreditsPage {
            today: credit.received_on,
            credits: vec![credit],
            targets: vec![target],
            changes: vec![],
            demo: true,
            draft: Draft::test_bank_allocation(1, &reference),
        };
        let checked = |html: &str| {
            html.split_once("name=\"confirm_owner\"")
                .unwrap()
                .1
                .split_once('>')
                .unwrap()
                .0
                .contains("checked")
        };
        assert!(
            checked(&page.render().unwrap()),
            "unchanged target retains deliberate confirmation after another validation error"
        );
        // Same destination ID with a changed observed balance is a different
        // reference, not a confirmation of the newly displayed selection.
        page.targets[0].balance -= 1;
        assert!(
            !checked(&page.render().unwrap()),
            "stale target cannot retain owner confirmation when selection no longer exists"
        );
    }

    #[test]
    fn bank_evidence_requires_a_source_and_explicit_complete_owner_or_unknown() {
        let mut f = BankEvidence::default();
        assert!(f.validate().is_err());
        f.bank_source = "Compte fictif".into();
        assert!(f.validate().unwrap().owner.is_none());
        f.bank_owner_name = "SCI Fictive".into();
        assert!(f.validate().is_err());
        f.bank_ownership = "sci".into();
        assert!(f.validate().is_err());
        f.bank_owner_address = "1 rue fictive".into();
        assert_eq!(
            f.validate().unwrap().owner,
            Some(("sci", "SCI Fictive", "1 rue fictive"))
        );
        f.bank_ownership = "unknown".into();
        assert!(f.validate().is_err());
        let today = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        assert!(positive_credit("0", today, today).is_err());
        assert!(positive_credit("10", today.succ_opt().unwrap(), today).is_err());
        assert_eq!(positive_credit("10,25", today, today).unwrap(), 1025);
    }
}
