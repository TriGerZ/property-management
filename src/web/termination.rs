//! Review the exact periods under the lease lock before changing the schedule.
use super::{AppError, LeaseForm, LeaseSaveError, LeaseStep, check_due};
use chrono::{Datelike, NaiveDate};
use sqlx::{FromRow, PgConnection};

#[derive(Clone, Debug, FromRow)]
pub(super) struct Period {
    pub id: i64,
    pub version: String,
    pub period_start: NaiveDate,
    pub period_end: NaiveDate,
    pub due_on: NaiveDate,
    pub rent_cents: i64,
    pub charges_cents: i64,
    pub charge_type: Option<String>,
    pub paid: i64,
    pub archived: bool,
    pub requested: bool,
}

impl Period {
    pub(super) fn protected(&self) -> bool {
        self.paid > 0 || self.archived || self.requested
    }
}

#[derive(Clone, Debug)]
pub(super) struct Review {
    pub periods: Vec<Period>,
    pub key: String,
    pub blocked: bool,
    pub can_record_departure: bool,
    pub manual_rebuild: bool,
    pub replacement: Option<Replacement>,
}

#[derive(Clone, Debug)]
pub(super) struct Replacement {
    pub original: Period,
    pub end: NaiveDate,
    pub days: u32,
    pub month_days: u32,
    pub rent: i64,
    pub charges: i64,
}

// Round each component to the nearest cent, ties upwards. Use a wide
// intermediate so even a legacy bigint amount can be multiplied safely.
pub(super) fn prorate(amount: i64, days: u32, month_days: u32) -> i64 {
    ((i128::from(amount) * i128::from(days) + i128::from(month_days / 2)) / i128::from(month_days))
        as i64
}

fn invalid(message: &'static str) -> LeaseSaveError {
    LeaseSaveError::Validation(AppError::Invalid(message), LeaseStep::Dates)
}

pub(super) fn actual_date(
    value: &str,
    start: NaiveDate,
    end: Option<NaiveDate>,
    today: NaiveDate,
) -> Result<Option<NaiveDate>, AppError> {
    if value.is_empty() {
        return Ok(None);
    }
    let day: NaiveDate = value
        .parse()
        .map_err(|_| AppError::Invalid("Date de départ ou de remise des clés invalide."))?;
    if day < start || day > today || end.is_none_or(|last| day > last) {
        return Err(AppError::Invalid(
            "Le départ effectif et la remise des clés doivent être passés ou aujourd’hui, entre le début et le dernier jour dû. Vérifiez le dernier jour dû.",
        ));
    }
    Ok(Some(day))
}

impl Review {
    fn new(periods: Vec<Period>, start: NaiveDate, end: Option<NaiveDate>, version: &str) -> Self {
        let blocked = periods.iter().any(Period::protected);
        let mut key = format!(
            "{version}-{start}-{}",
            end.map_or(String::new(), |v| v.to_string())
        );
        let mut replacement = None;
        let mut manual_rebuild = false;
        for d in &periods {
            key.push_str(&format!(
                "-{}-{}-{}-{}-{}",
                d.id, d.version, d.paid, d.archived, d.requested
            ));
            // Only retained days need a replacement. A start-day correction
            // is not a departure prorata, and a partial/legacy period has no
            // trustworthy monthly denominator. Leave these gaps for review.
            if d.period_end < start || end.is_some_and(|last| d.period_start > last) {
                continue;
            }
            if d.period_start < start {
                manual_rebuild = true;
                continue;
            }
            if let Some(last) = end
                && last < d.period_end
            {
                if d.period_start.day() != 1
                    || d.period_end.succ_opt().map(|v| v.day()) != Some(1)
                    || d.period_start.with_day(1) != d.period_end.with_day(1)
                    || replacement.is_some()
                {
                    manual_rebuild = true;
                    continue;
                }
                let days = last.day();
                let month_days = d.period_end.day();
                let rent = prorate(d.rent_cents, days, month_days);
                let charges = prorate(d.charges_cents, days, month_days);
                if check_due(rent, charges).is_err() {
                    manual_rebuild = true;
                    continue;
                }
                replacement = Some(Replacement {
                    original: d.clone(),
                    end: last,
                    days,
                    month_days,
                    rent,
                    charges,
                });
            }
        }
        // Keep the entire date correction manual if any retained period
        // cannot be safely prorated, rather than partially inventing a new
        // balance for one boundary of a multi-period change.
        if manual_rebuild {
            replacement = None;
        }
        Self {
            periods,
            key,
            blocked,
            can_record_departure: false,
            manual_rebuild,
            replacement,
        }
    }

    fn confirmed(&self, f: &LeaseForm) -> bool {
        !self.blocked
            && f.retire_unpaid == Some(true)
            && f.exit_key.as_ref() == Some(&self.key)
            && match &self.replacement {
                Some(r) => {
                    f.final_rent == Some(r.rent)
                        && f.final_charges == Some(r.charges)
                        && f.final_deadline.is_some()
                }
                None => {
                    f.final_rent.is_none()
                        && f.final_charges.is_none()
                        && f.final_deadline.is_none()
                }
            }
    }
}

pub(super) async fn adjust(
    db: &mut PgConnection,
    f: &LeaseForm,
    start: NaiveDate,
    end: Option<NaiveDate>,
) -> Result<(), LeaseSaveError> {
    let (version, previous_start, previous_end, held): (String, NaiveDate, Option<NaiveDate>, bool) = sqlx::query_as(
        "SELECT xmin::text,start_on,end_on, EXISTS(SELECT FROM rent_dues d WHERE d.lease_id=leases.id AND d.reconciliation_required) FROM leases WHERE id=$1 AND property_id=$2 FOR UPDATE",
    )
    .bind(f.id)
    .bind(f.property_id)
    .fetch_one(&mut *db)
    .await?;
    // A held period is an outstanding obligation to review, not a basis for a
    // second departure or reopening. Contact edits may still be saved.
    if held {
        if start != previous_start || end != previous_end || f.exit_key.is_some() {
            return Err(invalid(
                "Départ déjà enregistré : les échéances historiques restent protégées même après régularisation hors application. Cette version ne permet pas de modifier à nouveau les dates.",
            ));
        }
        return Ok(());
    }
    // Inspect allocations in a fresh statement after any concurrent writers finish.
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT id FROM rent_dues WHERE lease_id=$1 AND cancelled_at IS NULL
        AND (period_start<$2 OR period_end>$3) ORDER BY id FOR UPDATE",
    )
    .bind(f.id)
    .bind(start)
    .bind(end)
    .fetch_all(&mut *db)
    .await?;
    if ids.is_empty() {
        if f.exit_key.is_some() {
            return Err(invalid(
                "Échéances déjà modifiées. Rechargez le bail avant toute nouvelle modification.",
            ));
        }
        return Ok(());
    }
    let periods = sqlx::query_as(
        "SELECT d.*,concat(d.xmin::text,':',
             coalesce((SELECT max(id) FROM payments WHERE due_id=d.id),0),':',
             coalesce((SELECT max(id) FROM payment_changes WHERE from_due=d.id OR due_id=d.id),0),':',
             coalesce((SELECT xmin::text FROM receipt_requests WHERE due_id=d.id),'')) version,
         l.paid,l.issued OR EXISTS(
             SELECT FROM payment_receipt_ledger WHERE due_id=d.id AND receipt_issued
         ) AS archived,
         EXISTS(SELECT FROM receipt_requests rr WHERE rr.due_id=d.id AND rr.requested_on IS NOT NULL) AS requested
         FROM rent_dues d JOIN rent_ledger l ON l.id=d.id
         WHERE d.id=ANY($1) ORDER BY d.period_start,d.id",
    )
    .bind(&ids)
    .fetch_all(&mut *db)
    .await?;
    let mut review = Review::new(periods, start, end, &version);
    if let Some(r) = &review.replacement {
        // Legacy snapshots can have overlapping dates. Do not generate a
        // prorated claim over a surviving due; let pending_periods subtract
        // all still-active intervals before requesting explicit amounts.
        let overlap: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM rent_dues WHERE lease_id=$1 AND cancelled_at IS NULL
             AND NOT(id=ANY($2)) AND period_start<=$3 AND period_end>=$4)",
        )
        .bind(f.id)
        .bind(&ids)
        .bind(r.end)
        .bind(r.original.period_start)
        .fetch_one(&mut *db)
        .await?;
        if overlap {
            review.manual_rebuild = true;
            review.replacement = None;
        }
    }
    review.can_record_departure = review.blocked
        && start == previous_start
        && end.is_some_and(|last| previous_end.is_none_or(|old| last < old));
    if review.can_record_departure
        && f.confirm_reconciliation == Some(true)
        && f.exit_key.as_ref() == Some(&review.key)
        && f.retire_unpaid != Some(true)
    {
        // Preserve the original obligations, allocations and archives. Quarantine
        // all affected periods rather than create a second claim over the same
        // days; an explicit reviewed financial correction is a separate task.
        sqlx::query("UPDATE rent_dues SET reconciliation_required=true WHERE id=ANY($1)")
            .bind(&ids)
            .execute(&mut *db)
            .await?;
        return Ok(());
    }
    if !review.confirmed(f) {
        return Err(LeaseSaveError::Review(Box::new(review)));
    }
    sqlx::query("UPDATE rent_dues SET cancelled_at=now() WHERE id=ANY($1)")
        .bind(&ids)
        .execute(&mut *db)
        .await?;
    if let Some(r) = review.replacement {
        let new_id: i64 = sqlx::query_scalar(
            "INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type)
             VALUES($1,$2,$3,$4,$5,$6,$7) RETURNING id",
        )
        .bind(f.id)
        .bind(r.original.period_start)
        .bind(r.end)
        .bind(f.final_deadline)
        .bind(r.rent)
        .bind(r.charges)
        .bind(&r.original.charge_type)
        .fetch_one(&mut *db)
        .await?;
        // The insert trigger snapshots today's parties. Carry forward the
        // original identities and legacy review state before committing.
        sqlx::query(
            "UPDATE rent_dues n SET tenant_name=o.tenant_name,tenant_address=o.tenant_address,
            rental_address=o.rental_address,ownership=o.ownership,owner_name=o.owner_name,
            owner_address=o.owner_address,identity_confirmed=o.identity_confirmed
            FROM rent_dues o WHERE n.id=$1 AND o.id=$2",
        )
        .bind(new_id)
        .bind(r.original.id)
        .execute(db)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn month(year: i32, month: u32, last: u32) -> Period {
        let start = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
        Period {
            id: 42,
            version: "1".into(),
            period_start: start,
            period_end: start.with_day(last).unwrap(),
            due_on: start,
            rent_cents: 93000,
            charges_cents: 6200,
            charge_type: Some("provisions".into()),
            paid: 0,
            archived: false,
            requested: false,
        }
    }

    #[test]
    fn final_month_prorates_rent_and_charges_by_actual_calendar_days() {
        for (year, m, last, days, rent, charges) in [
            (2026, 12, 31, 15, 45000, 3000),
            (2024, 2, 29, 15, 48103, 3207),
            (2025, 2, 28, 1, 3321, 221),
            (2025, 4, 30, 15, 46500, 3100),
        ] {
            let d = month(year, m, last);
            let plan = Review::new(
                vec![d.clone()],
                d.period_start,
                d.period_start.with_day(days),
                "1",
            );
            let r = plan.replacement.unwrap();
            assert_eq!((r.days, r.month_days), (days, last));
            assert_eq!((r.rent, r.charges), (rent, charges));
            assert_eq!(r.original.charge_type.as_deref(), Some("provisions"));
        }
        assert_eq!(prorate(1, 15, 30), 1);
        assert_eq!(prorate(i64::MAX, 31, 31), i64::MAX);
    }

    #[test]
    fn only_a_current_explicit_review_can_replace_an_unpaid_month() {
        let d = month(2026, 12, 31);
        let end = d.period_start.with_day(15);
        let plan = Review::new(vec![d.clone()], d.period_start, end, "3");
        let mut f = LeaseForm {
            exit_key: Some(plan.key.clone()),
            final_rent: Some(45000),
            final_charges: Some(3000),
            final_deadline: Some(d.due_on),
            ..Default::default()
        };
        assert!(!plan.confirmed(&f));
        f.retire_unpaid = Some(true);
        assert!(plan.confirmed(&f));
        assert!(!Review::new(vec![d.clone()], d.period_start, end, "4").confirmed(&f));
        let future = month(2027, 1, 31);
        let plan2 = Review::new(vec![d.clone(), future], d.period_start, end, "3");
        assert!(!plan2.confirmed(&f));
        f.final_charges = Some(0);
        assert!(!plan.confirmed(&f));
        f.final_charges = Some(3000);
        f.final_deadline = None;
        assert!(!plan.confirmed(&f));
        for archived in [true, false] {
            let protected = Period {
                paid: if archived { 0 } else { 2000 },
                archived,
                ..d.clone()
            };
            let blocked = Review::new(vec![protected], d.period_start, end, "3");
            assert!(blocked.blocked);
            assert_eq!(blocked.replacement.as_ref().unwrap().rent, 45000);
            assert!(!blocked.confirmed(&f));
        }
    }

    #[test]
    fn protected_review_key_changes_with_credit_or_archive() {
        let mut d = month(2026, 12, 31);
        let last = d.period_start.with_day(15);
        d.paid = 100;
        let first = Review::new(vec![d.clone()], d.period_start, last, "1");
        d.paid = 200;
        let second = Review::new(vec![d.clone()], d.period_start, last, "1");
        d.archived = true;
        let third = Review::new(vec![d.clone()], d.period_start, last, "1");
        assert_ne!(first.key, second.key);
        assert_ne!(second.key, third.key);
        d.version = "2".into();
        let corrected = Review::new(vec![d.clone()], d.period_start, last, "1");
        assert_ne!(third.key, corrected.key);
    }

    #[test]
    fn no_automatic_proration_of_irregular_or_zero_value_intervals() {
        let mut d = month(2026, 12, 31);
        let start = d.period_start;
        d.period_start = start.with_day(2).unwrap();
        let plan = Review::new(vec![d.clone()], start, start.with_day(15), "1");
        assert!(plan.manual_rebuild);
        assert!(plan.replacement.is_none());
        d.period_start = start;
        d.rent_cents = 1;
        d.charges_cents = 0;
        let plan = Review::new(vec![d.clone()], start, Some(start), "1");
        assert!(plan.manual_rebuild);
        assert!(plan.replacement.is_none());
        let plan = Review::new(vec![d], start.pred_opt().unwrap(), start.pred_opt(), "1");
        assert!(!plan.manual_rebuild);
        assert!(plan.replacement.is_none());
    }

    #[test]
    fn clipped_first_and_last_periods_require_a_fresh_manual_review() {
        let mut first = month(2026, 11, 30);
        first.period_start = first.period_start.with_day(10).unwrap();
        let mut last = month(2026, 12, 25);
        last.id = 43;
        let start = first.period_start.with_day(15).unwrap();
        let end = last.period_start.with_day(20);
        let plan = Review::new(vec![first.clone(), last.clone()], start, end, "1");
        assert!(plan.manual_rebuild);
        assert!(plan.replacement.is_none());
        let mut f = LeaseForm {
            retire_unpaid: Some(true),
            exit_key: Some(plan.key.clone()),
            ..Default::default()
        };
        assert!(plan.confirmed(&f));
        f.final_rent = Some(123);
        assert!(!plan.confirmed(&f));
        f.final_rent = None;
        let new_dates = Review::new(
            vec![first.clone(), last.clone()],
            start,
            end.unwrap().with_day(21),
            "1",
        );
        assert!(!new_dates.confirmed(&f));
        for (paid, archived, requested) in [(1, false, false), (0, true, false), (0, false, true)] {
            let protected = Period {
                paid,
                archived,
                requested,
                ..last.clone()
            };
            let plan = Review::new(vec![first.clone(), protected], start, end, "1");
            assert!(plan.blocked);
            f.exit_key = Some(plan.key.clone());
            assert!(!plan.confirmed(&f));
        }
        f.exit_key = Some(plan.key.clone());
        last.version = "2".into();
        let changed = Review::new(vec![first, last], start, end, "1");
        assert!(!changed.confirmed(&f));
    }
}

#[cfg(test)]
mod actual_dates_tests {
    use super::*;
    #[test]
    fn actual_departure_is_not_assumed_from_last_day_owed() {
        let start = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let today = start.with_day(20).unwrap();
        let end = start.with_day(31);
        assert!(actual_date("", start, end, today).unwrap().is_none());
        assert_eq!(
            actual_date("2026-12-15", start, end, today).unwrap(),
            start.with_day(15)
        );
        assert!(actual_date("2026-12-21", start, end, today).is_err());
        assert!(actual_date("2026-12-15", start, None, today).is_err());
        assert!(actual_date("2026-12-15", start, start.with_day(10), today).is_err());
    }
}
