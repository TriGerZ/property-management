//! Preserve schedule terms that applied before a prospective amendment.
use super::{AppError, LeaseForm, LeaseSaveError, LeaseStep};
use chrono::{Datelike, NaiveDate};
use sqlx::PgConnection;

type Terms<'a> = (Option<i64>, Option<i64>, Option<&'a str>, Option<i32>);

fn invalid(message: &'static str) -> LeaseSaveError {
    LeaseSaveError::Validation(AppError::Invalid(message), LeaseStep::Financial)
}

pub(super) async fn preserve_before_change(
    db: &mut PgConnection,
    form: &LeaseForm,
    start: NaiveDate,
    end: Option<NaiveDate>,
    today: NaiveDate,
    proposed: Terms<'_>,
) -> Result<(), LeaseSaveError> {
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
    let (rent, charges, mode, day, old_start, old_end, cutoff, last_change): Previous = sqlx::query_as(
        "SELECT rent_cents,charges_cents,charge_type,due_day,start_on,end_on,tracking_start_on,
             (SELECT max(valid_until) FROM lease_term_history WHERE lease_id=leases.id)
             FROM leases WHERE id=$1 FOR UPDATE",
    )
    .bind(form.id)
    .fetch_one(&mut *db)
    .await?;
    if last_change.is_some() && start < old_start {
        return Err(invalid(
            "Le début d’un bail dont les termes ont changé ne peut pas être avancé sans vérifier les périodes historiques.",
        ));
    }
    let confirmed = form.confirm_old_terms.as_deref() == Some("yes");
    let old_first = old_start.max(cutoff.unwrap_or(old_start));
    let new_first = start.max(cutoff.unwrap_or(start));
    let extended_past = old_end.is_some_and(|last| {
        last < today && end.is_none_or(|new| new > last)
    });
    if !confirmed && ((new_first < old_first && new_first < today) || extended_past) {
        return Err(invalid("L’extension du bail ajoute des jours historiques au suivi. Vérifiez les conditions de ces périodes avant de confirmer."));
    }
    if (rent, charges, mode.as_deref(), day) == proposed {
        return Ok(());
    }

    // Legacy leases with an unset schedule can be completed only when the
    // operator confirms the supplied terms for all tracked past dates.
    if day.is_none() || mode.is_none() {
        if !confirmed || !form.terms_effective_on.is_empty() || last_change.is_some() {
            return Err(invalid(
                "Pour compléter ce bail ancien, vérifiez les conditions de toutes les périodes suivies et confirmez-les, sans date de changement.",
            ));
        }
        return Ok(());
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
    let conflict: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM rent_dues WHERE lease_id=$1 AND cancelled_at IS NULL AND period_end >= $2)",
    )
    .bind(form.id)
    .bind(effective)
    .fetch_one(&mut *db)
    .await?;
    if conflict {
        return Err(invalid(
            "Une échéance existe déjà pour ce mois ou après. Choisissez un mois non encore créé ; les échéances existantes restent inchangées.",
        ));
    }
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM pending_periods WHERE lease_id=$1 AND NOT partial AND period_start<$2)",
    )
    .bind(form.id)
    .bind(effective)
    .fetch_one(&mut *db)
    .await?;
    if missing && !confirmed {
        return Err(invalid(
            "Des mois antérieurs ne sont pas encore enregistrés. Vérifiez que les anciennes conditions leur correspondent avant de confirmer ; sinon régularisez ces périodes séparément.",
        ));
    }
    // A repeat descriptive correction after a completed lease leaves the
    // earlier historical snapshot intact.
    if !closed || last_change.is_none_or(|last| effective > last) {
        sqlx::query(
            "INSERT INTO lease_term_history(lease_id,valid_until,rent_cents,charges_cents,charge_type,due_day)
             SELECT id,$2,rent_cents,charges_cents,charge_type,due_day FROM leases WHERE id=$1",
        )
        .bind(form.id)
        .bind(effective)
        .execute(db)
        .await?;
    }
    Ok(())
}
