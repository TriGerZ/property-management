//! Changes to an allocation never rewrite the source bank entry.
use super::{
    AppError, Form, FromRow, NaiveDate, Path, PgPool, Redirect, Result, State, cents, lock_due,
    required,
};
use serde::Deserialize;

#[derive(Default, FromRow, Deserialize)]
pub struct Identity {
    #[serde(skip)]
    pub(super) identity_confirmed: bool,
    pub(super) tenant_name: String,
    pub(super) tenant_address: String,
    pub(super) rental_address: String,
    pub(super) ownership: String,
    pub(super) owner_name: String,
    pub(super) owner_address: String,
}

#[derive(FromRow)]
pub(super) struct Change {
    pub(super) payment_id: i64,
    pub(super) external_reference: String,
    pub(super) previous_amount: i64,
    pub(super) kind: String,
    pub(super) reason: String,
    pub(super) from_due: Option<i64>,
    pub(super) due_id: Option<i64>,
    pub(super) amount_cents: i64,
    pub(super) received_on: NaiveDate,
    pub(super) changed_on: NaiveDate,
    pub(super) refund_on: Option<NaiveDate>,
    pub(super) refund_cents: Option<i64>,
}

#[derive(FromRow)]
pub(super) struct Target {
    pub(super) id: i64,
    version: String,
    pub(super) label: String,
    pub(super) tenant_name: String,
    pub(super) period_start: NaiveDate,
    pub(super) period_end: NaiveDate,
    pub(super) balance: i64,
    ownership: String,
    owner_name: String,
    owner_address: String,
}

impl Target {
    pub(super) fn reference(&self) -> String {
        format!("{}:{}", self.version, self.balance)
    }

    pub(super) fn verification(&self, balance: String) -> super::TargetVerification {
        super::TargetVerification::new(
            self.id,
            (self.period_start, self.period_end),
            format!("{balance} €"),
            (&self.label, &self.tenant_name),
            (&self.ownership, &self.owner_name, &self.owner_address),
        )
    }
}

fn target_id(reference: &str) -> Option<i64> {
    reference
        .split(':')
        .next()
        .and_then(|id| id.parse().ok())
        .filter(|id| *id > 0)
}

#[derive(Default)]
pub(super) struct Review {
    pub(super) draft: Option<Identity>,
    pub(super) confirmed: Option<Identity>,
    pub(super) changes: Vec<Change>,
    pub(super) targets: Vec<Target>,
    pub(super) refunded_payments: Vec<i64>,
    pub(super) amendments: super::due_amendments::Amendments,
}
impl Review {
    pub(super) fn has_refund(&self, payment: impl std::borrow::Borrow<i64>) -> bool {
        self.refunded_payments.contains(payment.borrow())
    }
}

// The same owner restriction applies to the picker and to direct submissions.
const TARGETS: &str = concat!(
    "SELECT l.id,",
    super::due_amendments::due_version_sql!(),
    " AS version,l.label,l.tenant_name,l.period_start,l.period_end,l.expected-l.paid AS balance,
    d.ownership,d.owner_name,d.owner_address
    FROM rent_dues s JOIN rent_dues d ON s.ownership=d.ownership AND s.owner_name=d.owner_name
    AND s.owner_address=d.owner_address JOIN rent_ledger l ON l.id=d.id
    WHERE s.id=$1 AND s.id<>d.id AND NOT s.reconciliation_required AND NOT d.reconciliation_required AND s.identity_confirmed AND d.identity_confirmed AND NOT l.issued
    AND ($2::bigint IS NULL OR d.id=$2) ORDER BY l.period_start DESC,l.id"
);

pub(super) async fn review(pool: &PgPool, id: Option<i64>) -> Result<Review> {
    let Some(id) = id else {
        return Ok(Review::default());
    };
    let amendments = super::due_amendments::review(pool, id).await?;
    let identity = amendments
        .current
        .as_ref()
        .ok_or(AppError::Missing)?
        .identity();
    let (draft, confirmed) = if identity.identity_confirmed {
        (None, Some(identity))
    } else {
        (Some(identity), None)
    };
    let changes = sqlx::query_as(
        "SELECT p.external_reference,c.*,c.recorded_at::date changed_on,
            coalesce((SELECT amount_cents FROM payment_changes a
                WHERE a.payment_id=c.payment_id AND a.id<c.id ORDER BY a.id DESC LIMIT 1),
                p.amount_cents) previous_amount
        FROM payment_changes c JOIN payments p ON p.id=c.payment_id
        WHERE c.from_due=$1 OR c.due_id=$1 ORDER BY c.id DESC",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let targets = sqlx::query_as(TARGETS)
        .bind(id)
        .bind(None::<i64>)
        .fetch_all(pool)
        .await?;
    let refunded_payments = sqlx::query_scalar(
        "SELECT DISTINCT c.payment_id FROM payment_changes c
         JOIN allocated_payments p ON p.id=c.payment_id
         WHERE p.due_id=$1 AND c.kind='refund'",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok(Review {
        draft,
        confirmed,
        changes,
        targets,
        refunded_payments,
        amendments,
    })
}

pub async fn confirm_identity(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<Identity>,
) -> Result<Redirect> {
    if !matches!(f.ownership.as_str(), "personal" | "sci") {
        return Err(AppError::Invalid("Vérifiez la détention du bien."));
    }
    let mut tx = pool.begin().await?;
    if lock_due(&mut tx, id).await? {
        return Err(AppError::Invalid("Quittance déjà émise."));
    }
    sqlx::query("UPDATE rent_dues SET tenant_name=$2,tenant_address=$3,rental_address=$4,
        owner_name=$5,owner_address=$6,ownership=$7,identity_confirmed=true WHERE id=$1 AND NOT identity_confirmed
        AND NOT EXISTS(SELECT FROM payment_receipt_ledger WHERE due_id=$1 AND receipt_issued AND tenant_name<>$2)
        RETURNING id")
        .bind(id)
        .bind(required(&f.tenant_name)?)
        .bind(required(&f.tenant_address)?)
        .bind(required(&f.rental_address)?)
        .bind(required(&f.owner_name)?)
        .bind(required(&f.owner_address)?)
        .bind(f.ownership)
        .fetch_optional(&mut *tx).await?.ok_or(AppError::Invalid("Coordonnées déjà confirmées ou incompatibles avec un reçu existant."))?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{id}")))
}

// Caller holds the due lock. A same-day credit with a higher ID sorts after
// the archived prefix. This also protects receipts predating paid_at_issue.
pub(super) async fn protect_history(
    db: &mut sqlx::PgConnection,
    due: i64,
    date: NaiveDate,
    id: i64,
) -> Result<()> {
    let protected: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM payment_receipt_ledger
        WHERE due_id=$1 AND receipt_issued AND (received_on,payment_id)>=($2,$3))",
    )
    .bind(due)
    .bind(date)
    .bind(id)
    .fetch_one(db)
    .await?;
    if protected {
        return Err(AppError::Invalid(
            "Cette opération modifierait un reçu déjà émis. Vérifiez la chronologie des versements.",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct Correction {
    due_id: i64,
    revision: i64,
    kind: String,
    reason: String,
    target: Option<String>,
    #[serde(default)]
    source_version: String,
    amount: Option<String>,
    received_on: Option<NaiveDate>,
    refund_on: Option<NaiveDate>,
}

impl Correction {
    fn allocation(
        &self,
        old: i64,
        date: NaiveDate,
        today: NaiveDate,
        surplus: i64,
    ) -> Result<(i64, NaiveDate)> {
        let input = || cents(self.amount.as_deref().unwrap_or_default());
        if self.kind != "refund" && self.refund_on.is_some() {
            return Err(AppError::Invalid(
                "Date de remboursement réservée à un remboursement.",
            ));
        }
        match self.kind.as_str() {
            "reverse" => Ok((0, date)),
            "transfer" => Ok((old, date)),
            "unmatch"
                if self.target.is_none() && self.amount.is_none() && self.received_on.is_none() =>
            {
                Ok((old, date))
            }
            "correct" => {
                let amount = input()?;
                let received = self
                    .received_on
                    .filter(|d| *d <= today)
                    .ok_or(AppError::Invalid("Date de réception invalide."))?;
                if amount == 0 || (amount, received) == (old, date) {
                    return Err(AppError::Invalid(
                        "Vérifiez la date et le montant corrigés.",
                    ));
                }
                Ok((amount, received))
            }
            "refund" => {
                let refund = input()?;
                if !self
                    .refund_on
                    .is_some_and(|day| day >= date && day <= today)
                {
                    return Err(AppError::Invalid(
                        "Indiquez la date réelle du remboursement, entre le versement et aujourd’hui.",
                    ));
                }
                if refund == 0 || refund > old || refund > surplus {
                    return Err(AppError::Invalid(
                        "Remboursement supérieur au versement ou au trop-perçu, ou montant nul.",
                    ));
                }
                Ok((old - refund, date))
            }
            _ => Err(AppError::Invalid("Correction inconnue.")),
        }
    }
}

pub async fn correct_payment(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(f): Form<Correction>,
) -> Result<Redirect> {
    let reason = required(&f.reason)?;
    let source = f.due_id;
    let target = if f.kind == "transfer" {
        f.target
            .as_deref()
            .and_then(target_id)
            .filter(|t| *t != source)
            .ok_or(AppError::Invalid("Choisissez une autre échéance."))?
    } else {
        source
    };
    let mut tx = pool.begin().await?;
    // Always take both locks in the same order, then re-read the revision.
    let mut ids = vec![source, target];
    ids.sort_unstable();
    ids.dedup();
    for due in ids {
        if lock_due(&mut tx, due).await? {
            return Err(AppError::Invalid("Quittance déjà émise."));
        }
    }
    // Allocation and release also share the original credit lock with the
    // bank-credit page. Always acquire due locks before the payment lock.
    sqlx::query("SELECT id FROM payments WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(AppError::Missing)?;
    let (old, date, today, surplus): (i64, NaiveDate, NaiveDate, i64) = sqlx::query_as(
        "SELECT amount_cents,received_on,current_date,l.paid-l.expected
         FROM allocated_payments p JOIN rent_ledger l ON l.id=p.due_id
         WHERE p.id=$1 AND p.due_id=$2 AND revision=$3",
    )
    .bind(id)
    .bind(source)
    .bind(f.revision)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Invalid(
        "Versement déjà modifié. Actualisez la page.",
    ))?;
    protect_history(&mut tx, source, date, id).await?;
    if matches!(f.kind.as_str(), "transfer" | "unmatch") {
        super::due_amendments::verify_payment_version(&mut tx, source, &f.source_version).await?;
    }
    if target != source {
        let current: Target = sqlx::query_as(TARGETS)
            .bind(source)
            .bind(target)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::Invalid(
                "Vérifiez le bailleur et l’échéance de destination.",
            ))?;
        if f.target.as_deref() != Some(current.reference().as_str()) {
            return Err(AppError::Invalid(
                "L’échéance de destination a changé. Vérifiez ses coordonnées et son nouveau solde avant de la sélectionner à nouveau.",
            ));
        }
    }
    if f.kind != "refund" {
        let has_refund: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM payment_changes WHERE payment_id=$1 AND kind='refund')",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if has_refund {
            return Err(AppError::Invalid(
                "Un remboursement est déjà enregistré pour ce versement. Une rectification distincte est nécessaire pour préserver le flux bancaire réel.",
            ));
        }
    }
    let (amount, received) = f.allocation(old, date, today, surplus)?;
    let refund_cents = (f.kind == "refund").then_some(old - amount);
    protect_history(&mut tx, target, received, id).await?;
    let allocation = (f.kind != "unmatch").then_some(target);
    sqlx::query("INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason,refund_on,refund_cents)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)").bind(id).bind(source).bind(allocation).bind(amount).bind(received)
        .bind(f.kind).bind(reason).bind(f.refund_on).bind(refund_cents).execute(&mut *tx).await?;
    tx.commit().await?;
    if allocation.is_none() {
        Ok(Redirect::to(&format!("/bank-credits#credit-{id}")))
    } else {
        Ok(Redirect::to(&format!("/rent/{target}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_targets_include_the_due_version_and_balance() {
        let day = NaiveDate::from_ymd_opt(2024, 4, 9).unwrap();
        let target = Target {
            id: 20,
            version: "20:8:5:3".into(),
            label: "Fictitious property".into(),
            tenant_name: "Fictitious tenant".into(),
            period_start: day,
            period_end: day,
            balance: -100,
            ownership: "personal".into(),
            owner_name: "Fictional owner".into(),
            owner_address: "Fictional address".into(),
        };
        assert_eq!(target.reference(), "20:8:5:3:-100");
        assert_eq!(target_id(&target.reference()), Some(20));
        assert_eq!(target_id("invalid"), None);
        assert_eq!(target_id("0:8:5:3:100"), None);
    }

    #[test]
    fn refunded_credit_only_offers_further_verified_refund_without_hiding_adjacent_actions() {
        let mut page = super::super::tests::example_page();
        page.section = "due".into();
        page.dues[0].paid = 110_000;
        let day = page.payments[0].received_on;
        page.payments[0].amount_cents = 60_000;
        page.payments[0].receipt_eligible = false;
        let mut adjacent = page.payments[0].clone();
        adjacent.payment_id = 8;
        adjacent.amount_cents = 50_000;
        adjacent.external_reference = "EXAMPLE-002".into();
        page.payments.push(adjacent);
        page.review.refunded_payments = vec![7];
        page.review.changes.push(Change {
            payment_id: 7,
            external_reference: "EXAMPLE-001".into(),
            previous_amount: 80_000,
            kind: "refund".into(),
            reason: "Fictional actual refund".into(),
            from_due: Some(12),
            due_id: Some(12),
            amount_cents: 60_000,
            received_on: day,
            changed_on: day.succ_opt().unwrap(),
            refund_on: day.succ_opt(),
            refund_cents: Some(20_000),
        });
        page.review.targets.push(Target {
            id: 20,
            version: "20:42:0:0".into(),
            label: "Other fictional property".into(),
            tenant_name: "Other fictional tenant".into(),
            period_start: day,
            period_end: day,
            balance: 100_000,
            ownership: "personal".into(),
            owner_name: "Fictional owner".into(),
            owner_address: "Fictional address".into(),
        });
        fn actions(html: &str, id: i64) -> Vec<&str> {
            html.split(&format!("action=\"/payments/{id}/corrections"))
                .skip(1)
                .map(|form| {
                    form.split_once("</form>")
                        .unwrap()
                        .0
                        .split_once("name=\"kind\" value=\"")
                        .unwrap()
                        .1
                        .split('"')
                        .next()
                        .unwrap()
                })
                .collect()
        }
        let html = askama::Template::render(&page).unwrap();
        assert_eq!(actions(&html, 7), ["refund"]);
        assert!(html.contains("Un remboursement est déjà enregistré pour ce versement"));
        assert_eq!(
            actions(&html, 8),
            ["correct", "transfer", "unmatch", "refund", "reverse"]
        );
        // Once the remaining allocation settles the due exactly, even the
        // refunded credit's further-refund form must no longer appear.
        page.dues[0].paid = page.dues[0].expected;
        page.payments[1].amount_cents = 34_000;
        let settled = askama::Template::render(&page).unwrap();
        assert!(actions(&settled, 7).is_empty());
        assert_eq!(
            actions(&settled, 8),
            ["correct", "transfer", "unmatch", "reverse"]
        );
    }

    #[test]
    fn corrections_preserve_bank_dates_and_bound_refunds_to_the_actual_excess() {
        let day = NaiveDate::from_ymd_opt(2024, 4, 9).unwrap();
        let today = day.succ_opt().unwrap();
        let mut f = Correction {
            kind: "refund".into(),
            amount: None,
            received_on: None,
            refund_on: Some(today),
            due_id: 1,
            target: None,
            source_version: String::new(),
            revision: 0,
            reason: "Test".into(),
        };
        for amount in ["0", "-1", "1.001", "1,01"] {
            f.amount = Some(amount.into());
            assert!(f.allocation(200, day, today, 100).is_err());
        }
        f.amount = Some("1".into());
        assert!(f.allocation(99, day, today, 200).is_err());
        assert!(f.allocation(200, day, today, -1).is_err());
        assert_eq!(f.allocation(200, day, today, 100).unwrap(), (100, day));
        for invalid in [None, day.pred_opt(), today.succ_opt()] {
            f.refund_on = invalid;
            assert!(f.allocation(200, day, today, 100).is_err());
        }
        f.refund_on = Some(today);
        assert_eq!(f.allocation(100, day, today, 100).unwrap(), (0, day));
        f.refund_on = None;
        f.kind = "correct".into();
        assert!(f.allocation(200, day, today, 0).is_err());
        f.received_on = today.succ_opt();
        assert!(f.allocation(200, day, today, 0).is_err());
        f.received_on = Some(day);
        assert!(f.allocation(100, day, today, 0).is_err());
        f.received_on = Some(today);
        assert_eq!(f.allocation(200, day, today, 0).unwrap(), (100, today));
        f.amount = Some("0".into());
        assert!(f.allocation(100, day, today, 0).is_err());
        f.kind = "transfer".into();
        assert_eq!(f.allocation(200, day, today, 0).unwrap(), (200, day));
        f.kind = "unmatch".into();
        assert!(f.allocation(200, day, today, 0).is_err());
        f.amount = None;
        f.received_on = None;
        assert_eq!(f.allocation(200, day, today, 0).unwrap(), (200, day));
        f.kind = "reverse".into();
        assert_eq!(f.allocation(200, day, today, 0).unwrap(), (0, day));
        f.kind = "unknown".into();
        assert!(f.allocation(100, day, today, 0).is_err());
    }
}
