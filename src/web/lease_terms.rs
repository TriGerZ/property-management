//! Preserve schedule terms that applied before a prospective amendment.
use super::{AppError, LeaseForm, LeaseSaveError, LeaseStep};
use chrono::{Datelike, NaiveDate};
use sqlx::PgConnection;

// Read the same exclusive term-history boundaries used by the due scheduler.
// A lease card is a contractual summary, not a reconstruction of actual dues.
// For future leases use the first day; for completed leases use the last day due.
// Keep nullable historical fields distinct from those of the latest amendment.
macro_rules! effective_terms_join {
    () => {
        " CROSS JOIN LATERAL (SELECT greatest(l.start_on,least(current_date,coalesce(l.end_on,current_date))) AS day) reference
          LEFT JOIN LATERAL (SELECT * FROM lease_term_history WHERE lease_id=l.id AND valid_until>reference.day ORDER BY valid_until LIMIT 1) h ON true
          CROSS JOIN LATERAL (SELECT coalesce(h.rent_cents,l.rent_cents) rent_cents,coalesce(h.charges_cents,l.charges_cents) charges_cents,
            CASE WHEN h.lease_id IS NOT NULL THEN h.charge_type ELSE l.charge_type END charge_type,
            CASE WHEN h.lease_id IS NOT NULL THEN h.due_day ELSE l.due_day END due_day) effective
          "
    };
}
pub(super) use effective_terms_join;

type Terms<'a> = (Option<i64>, Option<i64>, Option<&'a str>, Option<i32>);

fn invalid(message: &'static str) -> LeaseSaveError {
    LeaseSaveError::Validation(AppError::Invalid(message), LeaseStep::Financial)
}

type Previous = (
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<i32>,
    NaiveDate,
    Option<NaiveDate>,
    Option<NaiveDate>,
    Option<NaiveDate>,
);

#[derive(Debug)]
struct Plan {
    effective: NaiveDate,
    confirmed: bool,
    append: bool,
}

impl Plan {
    fn verify(&self, conflict: bool, missing: bool) -> Result<(), LeaseSaveError> {
        if conflict {
            return Err(invalid(
                "Une échéance existe déjà pour ce mois ou après. Choisissez un mois non encore créé ; les échéances existantes restent inchangées.",
            ));
        }
        if missing && !self.confirmed {
            return Err(invalid(
                "Des mois antérieurs ne sont pas encore enregistrés. Vérifiez que les anciennes conditions leur correspondent avant de confirmer ; sinon régularisez ces périodes séparément.",
            ));
        }
        Ok(())
    }
}

fn amendment_plan(
    previous: Previous,
    form: &LeaseForm,
    start: NaiveDate,
    end: Option<NaiveDate>,
    today: NaiveDate,
    proposed: Terms<'_>,
) -> Result<Option<Plan>, LeaseSaveError> {
    let (rent, charges, mode, day, old_start, old_end, cutoff, last_change) = previous;
    if last_change.is_some() && start < old_start {
        return Err(invalid(
            "Le début d’un bail dont les termes ont changé ne peut pas être avancé sans vérifier les périodes historiques.",
        ));
    }
    let confirmed = form.confirm_old_terms.as_deref() == Some("yes");
    let old_first = old_start.max(cutoff.unwrap_or(old_start));
    let new_first = start.max(cutoff.unwrap_or(start));
    let extended_past =
        old_end.is_some_and(|last| last < today && end.is_none_or(|new| new > last));
    if !confirmed && ((new_first < old_first && new_first < today) || extended_past) {
        return Err(invalid(
            "L’extension du bail ajoute des jours historiques au suivi. Vérifiez les conditions de ces périodes avant de confirmer.",
        ));
    }
    if (rent, charges, mode.as_deref(), day) == proposed {
        return Ok(None);
    }

    // Legacy leases with an unset schedule can be completed only when the
    // operator confirms the supplied terms for all tracked past dates.
    if day.is_none() || mode.is_none() {
        if !confirmed || !form.terms_effective_on.is_empty() || last_change.is_some() {
            return Err(invalid(
                "Pour compléter ce bail ancien, vérifiez les conditions de toutes les périodes suivies et confirmez-les, sans date de changement.",
            ));
        }
        return Ok(None);
    }
    let month = today.with_day(1).unwrap();
    // A completed contract can retain a descriptive correction without
    // rewriting any existing due. New full historical gaps need verification
    // first rather than using these corrected descriptive terms.
    let closed = old_end.is_some_and(|last| last < today) && end == old_end && start == old_start;
    let effective = if closed && form.terms_effective_on.is_empty() && confirmed {
        old_end
            .and_then(|day| day.succ_opt())
            .ok_or(invalid("Date de fin invalide."))?
    } else {
        let effective = form
            .terms_effective_on
            .parse::<NaiveDate>()
            .ok()
            .filter(|date| date.day() == 1 && *date >= month && end.is_none_or(|last| *date <= last))
            .ok_or(invalid("Indiquez le premier jour du mois à partir duquel les nouvelles conditions s’appliquent (ce mois ou un mois à venir)."))?;
        if last_change.is_some_and(|last| effective <= last || last > today) {
            return Err(invalid(
                "Un changement est déjà programmé. Attendez son entrée en vigueur avant une nouvelle modification.",
            ));
        }
        effective
    };
    Ok(Some(Plan {
        effective,
        confirmed,
        append: !closed || last_change.is_none_or(|last| effective > last),
    }))
}

pub(super) async fn preserve_before_change(
    db: &mut PgConnection,
    form: &LeaseForm,
    start: NaiveDate,
    end: Option<NaiveDate>,
    today: NaiveDate,
    proposed: Terms<'_>,
) -> Result<(), LeaseSaveError> {
    let previous: Previous = sqlx::query_as(
        "SELECT rent_cents,charges_cents,charge_type,due_day,start_on,end_on,tracking_start_on,
         (SELECT max(valid_until) FROM lease_term_history WHERE lease_id=leases.id)
         FROM leases WHERE id=$1 FOR UPDATE",
    )
    .bind(form.id)
    .fetch_one(&mut *db)
    .await?;
    let Some(plan) = amendment_plan(previous, form, start, end, today, proposed)? else {
        return Ok(());
    };
    let conflict: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM rent_dues WHERE lease_id=$1 AND cancelled_at IS NULL AND period_end >= $2)",
    )
    .bind(form.id)
    .bind(plan.effective)
    .fetch_one(&mut *db)
    .await?;
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM pending_periods WHERE lease_id=$1 AND NOT partial AND period_start<$2)",
    )
    .bind(form.id)
    .bind(plan.effective)
    .fetch_one(&mut *db)
    .await?;
    plan.verify(conflict, missing)?;
    if plan.append {
        sqlx::query(
            "INSERT INTO lease_term_history(lease_id,valid_until,rent_cents,charges_cents,charge_type,due_day)
             SELECT id,$2,rent_cents,charges_cents,charge_type,due_day FROM leases WHERE id=$1",
        )
        .bind(form.id)
        .bind(plan.effective)
        .execute(db)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(value: &str) -> NaiveDate {
        value.parse().unwrap()
    }

    fn previous() -> Previous {
        (
            Some(90000),
            Some(10000),
            Some("provisions".into()),
            Some(5),
            d("2026-10-01"),
            None,
            None,
            None,
        )
    }

    const OLD: Terms<'static> = (Some(90000), Some(10000), Some("provisions"), Some(5));
    const NEW: Terms<'static> = (Some(95000), Some(11000), Some("provisions"), Some(5));

    #[test]
    fn dates_and_existing_claims_govern_prospective_amendments() {
        let start = d("2026-10-01");
        let today = d("2026-12-15");
        let mut f = LeaseForm::default();
        for date in ["", "2026-11-01", "2026-12-15", "invalid"] {
            f.terms_effective_on = date.into();
            assert!(amendment_plan(previous(), &f, start, None, today, NEW).is_err());
        }
        f.terms_effective_on = "2027-01-01".into();
        let plan = amendment_plan(previous(), &f, start, None, today, NEW)
            .unwrap()
            .unwrap();
        assert_eq!(plan.effective, d("2027-01-01"));
        assert!(plan.append);
        assert!(plan.verify(true, false).is_err());
        assert!(plan.verify(false, true).is_err());
        assert!(plan.verify(false, false).is_ok());
        f.confirm_old_terms = Some("yes".into());
        let plan = amendment_plan(previous(), &f, start, None, today, NEW)
            .unwrap()
            .unwrap();
        assert!(plan.verify(false, true).is_ok());
        assert!(plan.verify(true, true).is_err());
        let mut scheduled = previous();
        scheduled.7 = Some(d("2027-02-01"));
        assert!(amendment_plan(scheduled, &f, start, None, today, NEW).is_err());
    }

    #[test]
    fn earlier_tracking_and_legacy_completion_require_verified_terms() {
        let start = d("2026-10-01");
        let earlier = d("2026-09-01");
        let today = d("2026-12-15");
        let mut f = LeaseForm::default();
        assert!(amendment_plan(previous(), &f, earlier, None, today, OLD).is_err());
        let mut fixed = previous();
        fixed.6 = Some(start);
        assert!(
            amendment_plan(fixed, &f, earlier, None, today, OLD)
                .unwrap()
                .is_none()
        );
        f.confirm_old_terms = Some("yes".into());
        assert!(
            amendment_plan(previous(), &f, earlier, None, today, OLD)
                .unwrap()
                .is_none()
        );
        let mut amended = previous();
        amended.7 = Some(d("2026-11-01"));
        assert!(amendment_plan(amended, &f, earlier, None, today, OLD).is_err());
        let mut legacy = previous();
        legacy.3 = None;
        assert!(
            amendment_plan(
                legacy.clone(),
                &LeaseForm::default(),
                start,
                None,
                today,
                NEW
            )
            .is_err()
        );
        assert!(
            amendment_plan(legacy, &f, start, None, today, NEW)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_completed_metadata_edit_keeps_the_original_snapshot() {
        let start = d("2026-10-01");
        let end = Some(d("2026-11-15"));
        let today = d("2026-12-15");
        let f = LeaseForm {
            confirm_old_terms: Some("yes".into()),
            ..Default::default()
        };
        let mut old = previous();
        old.5 = end;
        let plan = amendment_plan(old.clone(), &f, start, end, today, NEW)
            .unwrap()
            .unwrap();
        assert_eq!(plan.effective, d("2026-11-16"));
        assert!(plan.append);
        old.7 = Some(plan.effective);
        assert!(
            !amendment_plan(old.clone(), &f, start, end, today, NEW)
                .unwrap()
                .unwrap()
                .append
        );
        assert!(amendment_plan(old, &LeaseForm::default(), start, None, today, OLD).is_err());
    }
}
