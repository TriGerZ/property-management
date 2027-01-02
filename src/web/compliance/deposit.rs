//! Contractual deposit basis and factual deposit repayment evidence.
use super::super::{AppError, LeaseForm as Wizard, Result, cents, required};
use super::contract::{Facts, date, regime};
use chrono::NaiveDate;
use property_management::obligations::{deposit_balance, deposit_deadline};

/// Contract facts at the constitution of the deposit, not the current
/// schedule. A missing advance frequency gives only an upper bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::web) struct DepositBasis {
    pub rent: i64,
    pub kind: String,
    pub advance: Option<i16>,
}

pub(in crate::web) struct SigningRent {
    pub proposed: Option<i64>,
    pub previous: Option<i64>,
    pub initial_scheduled: Option<i64>,
    pub plan_rewrite: bool,
    pub effective: bool,
}

impl DepositBasis {
    /// Whether a genuine initial proposal can still be rewritten while
    /// recording a verified signature. A simultaneous amendment retains the
    /// earlier financial fact rather than substituting the latest rent.
    pub fn signing_plan_rewrite(
        &self,
        kind: &str,
        advance: Option<i16>,
        schedule: SigningRent,
    ) -> Result<bool> {
        // Only rent and charges have an effective-date history. An original
        // regime/frequency change requires a separately evidenced correction.
        if self.kind != kind || self.advance != advance {
            return Err(AppError::Invalid(
                "Pour confirmer la signature, le type et la périodicité d’origine du dépôt doivent correspondre aux conditions du contrat signé.",
            ));
        }
        if schedule.plan_rewrite && Some(self.rent) == schedule.proposed {
            return Ok(true);
        }
        let prior_rent = schedule.initial_scheduled.or(schedule.previous);
        let already_scheduled =
            schedule.initial_scheduled == Some(self.rent) && schedule.proposed == schedule.previous;
        let new_amendment = schedule.effective && schedule.proposed != schedule.previous;
        if prior_rent != Some(self.rent)
            || (Some(self.rent) != schedule.proposed && !(already_scheduled || new_amendment))
        {
            return Err(AppError::Invalid(
                "Confirmez d’abord les conditions initiales du bail signé, puis renseignez séparément leur changement effectif.",
            ));
        }
        Ok(false)
    }

    pub fn declared(rent: i64, kind: &str, advance: Option<i16>) -> Self {
        Self {
            rent,
            kind: kind.to_owned(),
            advance,
        }
    }

    pub fn stored(rent: Option<i64>, kind: Option<String>, advance: Option<i16>) -> Option<Self> {
        rent.zip(kind).map(|(rent, kind)| Self {
            rent,
            kind,
            advance,
        })
    }

    pub fn from_form(f: &Wizard) -> Result<Option<Self>> {
        if f.deposit_basis_rent.is_empty()
            && f.deposit_basis_kind.is_empty()
            && f.deposit_basis_advance.is_empty()
        {
            return Ok(None);
        }
        let rent = cents(&f.deposit_basis_rent)?;
        if !matches!(
            f.deposit_basis_kind.as_str(),
            "empty" | "furnished" | "other"
        ) {
            return Err(AppError::Invalid(
                "Précisez le type de bail à la constitution du dépôt.",
            ));
        }
        let advance = match f.deposit_basis_advance.as_str() {
            "" => None,
            "1" | "2" | "3" => f.deposit_basis_advance.parse().ok(),
            _ => {
                return Err(AppError::Invalid(
                    "Périodicité à la constitution du dépôt invalide.",
                ));
            }
        };
        Ok(Some(Self::declared(rent, &f.deposit_basis_kind, advance)))
    }

    pub fn preserve(known: Option<Self>, supplied: Option<Self>) -> Result<Option<Self>> {
        match (known, supplied) {
            (Some(mut known), Some(supplied)) => {
                if known.rent != supplied.rent
                    || known.kind != supplied.kind
                    || known.advance.is_some()
                        && supplied.advance.is_some()
                        && known.advance != supplied.advance
                {
                    return Err(AppError::Invalid(
                        "Les conditions d’origine du dépôt sont déjà enregistrées. Ne les remplacez pas par les conditions actuelles du bail.",
                    ));
                }
                known.advance = known.advance.or(supplied.advance);
                Ok(Some(known))
            }
            (Some(known), None) => Ok(Some(known)),
            (None, supplied) => Ok(supplied),
        }
    }

    pub(super) fn cap(&self) -> Option<u64> {
        regime(&self.kind, false)?.deposit_cap(self.rent as u64, self.advance.unwrap_or(1) as u8)
    }

    pub fn validate(&self, deposit: i64) -> Result<()> {
        if self.cap().is_some_and(|max| deposit as u64 > max) {
            return Err(AppError::Invalid(
                "Dépôt excessif hors charges à la constitution : un mois en location nue, deux en meublé, aucun si paiement trimestriel à l’avance.",
            ));
        }
        Ok(())
    }
}

/// A correction is an explicit declaration that the recorded contract
/// was wrong, not permission to change what the tenant actually paid.
pub(in crate::web) struct DepositCorrection {
    old: Option<DepositBasis>,
    old_deposit: Option<i64>,
    new: DepositBasis,
    new_deposit: Option<i64>,
    reason: String,
}

impl DepositCorrection {
    pub fn parse(
        f: &Wizard,
        old: Option<&DepositBasis>,
        old_deposit: Option<i64>,
        deposit: Option<i64>,
        supplied: Option<&DepositBasis>,
        open_plan: bool,
    ) -> Result<Option<Self>> {
        match f.correct_deposit_basis.as_deref() {
            None | Some("") if f.deposit_basis_correction_reason.trim().is_empty() => {
                return Ok(None);
            }
            Some("yes") => {}
            _ => {
                return Err(AppError::Invalid(
                    "Confirmez explicitement la rectification du dépôt.",
                ));
            }
        }
        if f.id == 0 || open_plan {
            return Err(AppError::Invalid(
                "Rectification réservée à un dépôt contractuel déjà déclaré.",
            ));
        }
        let reason = required(&f.deposit_basis_correction_reason)?;
        let basis = supplied.ok_or(AppError::Invalid(
            "Renseignez les conditions d’origine vérifiées du dépôt.",
        ))?;
        if old == Some(basis) && old_deposit == deposit {
            return Err(AppError::Invalid(
                "Aucune rectification du dépôt à enregistrer.",
            ));
        }
        Ok(Some(Self {
            old: old.cloned(),
            old_deposit,
            new: basis.clone(),
            new_deposit: deposit,
            reason: reason.to_owned(),
        }))
    }

    pub async fn record(
        &self,
        db: &mut sqlx::PgConnection,
        lease_id: i64,
        old_provisional: bool,
    ) -> Result<()> {
        sqlx::query("INSERT INTO lease_deposit_basis_changes(lease_id,old_rent_cents,old_kind,old_advance_months,old_deposit_cents,old_provisional,
            new_rent_cents,new_kind,new_advance_months,new_deposit_cents,reason) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
            .bind(lease_id).bind(self.old.as_ref().map(|basis| basis.rent)).bind(self.old.as_ref().map(|basis| basis.kind.as_str()))
            .bind(self.old.as_ref().and_then(|basis| basis.advance)).bind(self.old_deposit).bind(old_provisional)
            .bind(self.new.rent).bind(&self.new.kind).bind(self.new.advance).bind(self.new_deposit).bind(&self.reason)
            .execute(db).await?;
        Ok(())
    }
}

/// Existing unchanged declarations are historical facts, not a new
/// collection. In particular a rent reduction does not reduce a deposit.
/// Never use the proposed/current rent or regime to validate an edited deposit.
pub(in crate::web) fn validate_deposit_change(
    old: Option<i64>,
    deposit: Option<i64>,
    creating: bool,
    basis: Option<&DepositBasis>,
    verified_correction: bool,
) -> Result<()> {
    if !creating && old == deposit {
        return Ok(());
    }
    let Some(deposit) = deposit.filter(|amount| *amount > 0) else {
        return Ok(());
    };
    if let Some(basis) = basis {
        if basis.cap().is_none() && !creating && !verified_correction {
            return Err(AppError::Invalid(
                "Régime d’origine particulier : documentez le contrôle manuel dans le motif de la rectification.",
            ));
        }
        return basis.validate(deposit);
    }
    if !creating {
        return Err(AppError::Invalid(
            "Renseignez les conditions d’origine vérifiées du dépôt avant de rectifier son montant.",
        ));
    }
    // A historical import with a later tracking boundary has no verified
    // initial terms. Do not invent them; the review asks for verification.
    Ok(())
}

#[derive(sqlx::FromRow)]
pub(super) struct DepositBasisChange {
    old_rent_cents: Option<i64>,
    old_kind: Option<String>,
    old_advance_months: Option<i16>,
    old_deposit_cents: Option<i64>,
    old_provisional: bool,
    new_rent_cents: i64,
    new_kind: String,
    new_advance_months: Option<i16>,
    new_deposit_cents: Option<i64>,
    pub(super) reason: String,
    pub(super) changed_on: NaiveDate,
}

impl DepositBasisChange {
    fn label(
        rent: Option<i64>,
        kind: Option<&str>,
        advance: Option<i16>,
        deposit: Option<i64>,
    ) -> String {
        let money = |amount: Option<i64>| {
            amount
                .map(crate::receipt::money)
                .unwrap_or_else(|| "Inconnu".into())
        };
        let kind = match kind {
            Some("empty") => "Location nue",
            Some("furnished") => "Location meublée",
            Some("other") => "Autre régime",
            _ => "Régime inconnu",
        };
        let period = match advance {
            Some(1) => "mensuelle",
            Some(2) => "bimestrielle",
            Some(3) => "trimestrielle",
            _ => "inconnue",
        };
        format!(
            "Loyer HC : {} · {} · Périodicité {} · Dépôt contractuel : {}",
            money(rent),
            kind,
            period,
            money(deposit)
        )
    }
    pub(super) fn before(&self) -> String {
        let mut label = Self::label(
            self.old_rent_cents,
            self.old_kind.as_deref(),
            self.old_advance_months,
            self.old_deposit_cents,
        );
        if self.old_provisional {
            label.push_str(" · Conditions précédemment provisoires");
        }
        label
    }
    pub(super) fn after(&self) -> String {
        Self::label(
            Some(self.new_rent_cents),
            Some(&self.new_kind),
            self.new_advance_months,
            self.new_deposit_cents,
        )
    }
}

// A deadline is based only on the authoritative, actual date kept on the lease.
// A legacy review date is evidence, not a second editable source.
pub(super) fn current_key_date(
    facts: &Facts,
    keys: Option<NaiveDate>,
    today: NaiveDate,
) -> Result<Option<NaiveDate>> {
    let legacy = date(facts.get("keys").map_or("", String::as_str))?;
    Ok(keys.filter(|day| *day <= today && legacy.is_none_or(|old| old == *day)))
}

pub(super) fn deposit_basis(
    facts: &Facts,
    keys: Option<NaiveDate>,
    today: NaiveDate,
) -> Result<Option<(NaiveDate, u64)>> {
    let Some(keys) = current_key_date(facts, keys, today)? else {
        return Ok(None);
    };
    let same = match facts.get("same").map(String::as_str) {
        Some("yes") => Some(true),
        Some("no") => Some(false),
        _ => None,
    };
    Ok(deposit_deadline(Some(keys), same).zip(reported_deposit_balance(facts)?))
}

pub(super) fn reported_deposit_balance(facts: &Facts) -> Result<Option<u64>> {
    let amount = |name| -> Result<Option<u64>> {
        facts
            .get(name)
            .filter(|v| !v.is_empty())
            .map(|v| cents(v).map(|amount| amount as u64))
            .transpose()
    };
    let received = amount("received")?;
    let deductions = amount("deductions")?;
    let proof = facts
        .get("proof_DeductionProof")
        .is_some_and(|v| v == "yes");
    Ok(received
        .zip(deductions)
        .and_then(|(a, b)| deposit_balance(a, b, proof)))
}

pub(super) type RecordedRepayment = (String, String, String, String);

pub(super) fn repayment_correction_needs_reason(
    previous: Option<&RecordedRepayment>,
    facts: &Facts,
) -> bool {
    previous.is_some_and(|(state, date, amount, reference)| {
        state == "returned"
            && [
                "deposit_state",
                "deposit_returned_on",
                "deposit_returned_amount",
                "deposit_reference",
            ]
            .into_iter()
            .zip([state, date, amount, reference])
            .any(|(key, previous)| facts.get(key).map_or("", String::as_str) != previous.as_str())
            && facts
                .get("deposit_correction_reason")
                .is_none_or(|v| v.trim().is_empty())
    })
}

pub(super) fn repayment_verified(
    facts: &Facts,
    keys: Option<NaiveDate>,
    lease_start: NaiveDate,
    today: NaiveDate,
    balance: u64,
) -> Result<bool> {
    let day = date(facts.get("deposit_returned_on").map_or("", String::as_str))?;
    let amount = facts
        .get("deposit_returned_amount")
        .filter(|v| !v.is_empty())
        .map(|v| cents(v).map(|amount| amount as u64))
        .transpose()?;
    Ok(keys.is_some()
        && day.is_some_and(|day| day >= lease_start && day <= today)
        && amount == Some(balance)
        && facts
            .get("deposit_reference")
            .is_some_and(|v| !v.trim().is_empty()))
}

pub(super) fn current_deposit_confirmation(facts: &Facts, keys: Option<NaiveDate>) -> bool {
    keys.is_some_and(|keys| {
        facts
            .get("deposit_keys")
            .is_some_and(|v| v == &keys.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::super::contract::Terms;
    use super::*;

    #[test]
    fn wizard_checks_verified_regime_and_signing_event() {
        let mut f = Wizard {
            kind: "empty".into(),
            signed_on: "2028-01-01".into(),
            energy_class: "F".into(),
            advance_months: "1".into(),
            ..Wizard::default()
        };
        let terms = Terms::parse(&f).unwrap();
        assert!(terms.energy("empty").is_err());
        assert!(terms.charge_mode("empty", "flat").is_err());
        assert!(
            DepositBasis::declared(90000, "empty", terms.advance)
                .validate(90001)
                .is_err()
        );
        assert!(
            DepositBasis::declared(90000, "furnished", terms.advance)
                .validate(180000)
                .is_ok()
        );
        assert!(
            DepositBasis::declared(90000, "furnished", terms.advance)
                .validate(180001)
                .is_err()
        );
        f.qualifying_share = "yes".into();
        f.advance_months = "3".into();
        let shared = Terms::parse(&f).unwrap();
        assert!(shared.charge_mode("empty", "flat").is_ok());
        assert!(
            DepositBasis::declared(90000, "empty", shared.advance)
                .validate(1)
                .is_err()
        );
        f.kind = "furnished".into();
        assert!(Terms::parse(&f).is_err());
        f.qualifying_share.clear();
        f.signed_on.clear();
        assert!(Terms::parse(&f).is_err());
        f.energy_class.clear();
        f.advance_months = "0".into();
        assert!(Terms::parse(&f).is_err());
    }

    #[test]
    fn deposit_validation_treats_unknown_advance_as_an_upper_bound() {
        for (kind, ordinary_cap) in [("empty", 50_101), ("furnished", 100_202)] {
            for (field, advance, cap) in [
                ("", None, ordinary_cap),
                ("1", Some(1), ordinary_cap),
                ("2", Some(2), ordinary_cap),
                ("3", Some(3), 0),
            ] {
                let form = Wizard {
                    kind: kind.into(),
                    advance_months: field.into(),
                    deposit_basis_rent: "501.01".into(),
                    deposit_basis_kind: kind.into(),
                    deposit_basis_advance: field.into(),
                    ..Wizard::default()
                };
                let terms = Terms::parse(&form).unwrap();
                let basis = DepositBasis::from_form(&form).unwrap().unwrap();
                assert_eq!(terms.advance, advance);
                assert_eq!(basis, DepositBasis::declared(50_101, kind, advance));
                assert_eq!(
                    DepositBasis::stored(Some(50_101), Some(kind.into()), advance),
                    Some(basis.clone())
                );
                assert_eq!(basis.cap(), Some(cap as u64), "{kind} / {field}");
                assert!(
                    validate_deposit_change(None, Some(cap), true, Some(&basis), false).is_ok()
                );
                assert!(
                    validate_deposit_change(None, Some(cap + 1), true, Some(&basis), false)
                        .is_err()
                );
            }

            // Completing an unknown original frequency must not rewrite a
            // previously recorded deposit, even if it is now known to exceed the cap.
            let unknown = DepositBasis::declared(50_101, kind, None);
            let quarterly = DepositBasis::declared(50_101, kind, Some(3));
            assert_eq!(
                DepositBasis::preserve(Some(unknown.clone()), None).unwrap(),
                Some(unknown.clone())
            );
            let completed = DepositBasis::preserve(Some(unknown), Some(quarterly.clone()))
                .unwrap()
                .unwrap();
            assert_eq!(completed, quarterly);
            assert!(
                validate_deposit_change(
                    Some(ordinary_cap),
                    Some(ordinary_cap),
                    false,
                    Some(&completed),
                    false
                )
                .is_ok()
            );
            assert!(
                validate_deposit_change(Some(ordinary_cap), Some(1), false, Some(&completed), true)
                    .is_err()
            );
        }

        for field in ["0", "4", "unknown"] {
            let form = Wizard {
                kind: "empty".into(),
                advance_months: field.into(),
                deposit_basis_rent: "501.01".into(),
                deposit_basis_kind: "empty".into(),
                deposit_basis_advance: field.into(),
                ..Wizard::default()
            };
            assert!(Terms::parse(&form).is_err());
            assert!(DepositBasis::from_form(&form).is_err());
        }
    }

    #[test]
    fn deposit_validation_uses_original_terms_not_amended_rent() {
        let original = DepositBasis::declared(90_000, "empty", Some(1));
        assert!(validate_deposit_change(None, Some(90_000), true, Some(&original), false).is_ok());
        assert!(validate_deposit_change(None, Some(90_001), true, Some(&original), false).is_err());
        assert!(
            validate_deposit_change(Some(90_000), Some(90_000), false, Some(&original), false)
                .is_ok()
        );
        // A subsequent furnished classification must not raise the old cap.
        assert!(
            validate_deposit_change(Some(90_000), Some(100_000), false, Some(&original), true)
                .is_err()
        );
        assert!(
            validate_deposit_change(Some(90_000), Some(85_000), false, Some(&original), true)
                .is_ok()
        );
        assert!(validate_deposit_change(Some(90_000), Some(90_000), false, None, false).is_ok());
        assert!(validate_deposit_change(Some(90_000), Some(89_000), false, None, true).is_err());
        assert!(
            DepositBasis::preserve(
                Some(original.clone()),
                Some(DepositBasis::declared(100_000, "empty", Some(1)))
            )
            .is_err()
        );
        assert!(
            DepositBasis::preserve(
                Some(original.clone()),
                Some(DepositBasis::declared(90_000, "furnished", Some(1)))
            )
            .is_err()
        );
        assert!(
            DepositBasis::preserve(
                Some(original.clone()),
                Some(DepositBasis::declared(90_000, "empty", Some(2)))
            )
            .is_err()
        );
        assert_eq!(
            DepositBasis::preserve(Some(original.clone()), None).unwrap(),
            Some(original.clone())
        );
        let unknown_period = DepositBasis::declared(90_000, "empty", None);
        let quarterly = DepositBasis::declared(90_000, "empty", Some(3));
        assert_eq!(
            DepositBasis::preserve(Some(unknown_period), Some(quarterly.clone())).unwrap(),
            Some(quarterly.clone())
        );
        assert!(quarterly.validate(1).is_err());
    }

    #[test]
    fn deposit_correction_requires_explicit_verified_facts_and_reason() {
        let old = DepositBasis::declared(90_000, "empty", Some(1));
        let new = DepositBasis::declared(90_000, "furnished", Some(1));
        let mut f = Wizard {
            id: 8,
            deposit_basis_correction_reason: "Verified original contract".into(),
            ..Wizard::default()
        };
        assert!(
            DepositCorrection::parse(
                &f,
                Some(&old),
                Some(90_000),
                Some(180_000),
                Some(&new),
                false
            )
            .is_err()
        );
        f.correct_deposit_basis = Some("yes".into());
        f.deposit_basis_correction_reason.clear();
        assert!(
            DepositCorrection::parse(
                &f,
                Some(&old),
                Some(90_000),
                Some(180_000),
                Some(&new),
                false
            )
            .is_err()
        );
        f.deposit_basis_correction_reason = "Verified original contract".into();
        assert!(
            DepositCorrection::parse(&f, Some(&old), Some(90_000), Some(180_000), None, false)
                .is_err()
        );
        assert!(
            DepositCorrection::parse(
                &f,
                Some(&old),
                Some(90_000),
                Some(90_000),
                Some(&old),
                false
            )
            .is_err()
        );
        assert!(
            DepositCorrection::parse(
                &f,
                Some(&old),
                Some(90_000),
                Some(180_000),
                Some(&new),
                true
            )
            .is_err()
        );
        let change = DepositCorrection::parse(
            &f,
            Some(&old),
            Some(90_000),
            Some(180_000),
            Some(&new),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.old.as_ref(), Some(&old));
        assert_eq!(change.new, new);
        assert!(
            validate_deposit_change(Some(90_000), Some(180_000), false, Some(&change.new), true)
                .is_ok()
        );
        let special = DepositBasis::declared(90_000, "other", None);
        assert!(
            validate_deposit_change(Some(90_000), Some(180_000), false, Some(&special), false)
                .is_err()
        );
        assert!(
            validate_deposit_change(Some(90_000), Some(180_000), false, Some(&special), true)
                .is_ok()
        );
        assert!(validate_deposit_change(Some(90_000), Some(180_000), false, None, true).is_err());
    }

    #[test]
    fn signing_rejects_later_rent_and_mismatched_regime_or_frequency_as_original_basis() {
        let original = DepositBasis::declared(90_000, "empty", Some(1));
        let latest = DepositBasis::declared(100_000, "empty", Some(1));
        let new_amendment = || SigningRent {
            proposed: Some(100_000),
            previous: Some(90_000),
            initial_scheduled: None,
            plan_rewrite: false,
            effective: true,
        };
        let already_scheduled = || SigningRent {
            proposed: Some(100_000),
            previous: Some(100_000),
            initial_scheduled: Some(90_000),
            plan_rewrite: false,
            effective: false,
        };
        assert!(
            latest
                .signing_plan_rewrite("empty", Some(1), new_amendment())
                .is_err()
        );
        assert!(
            latest
                .signing_plan_rewrite("empty", Some(1), already_scheduled())
                .is_err()
        );
        assert!(
            !original
                .signing_plan_rewrite("empty", Some(1), new_amendment())
                .unwrap()
        );
        assert!(
            !original
                .signing_plan_rewrite("empty", Some(1), already_scheduled())
                .unwrap()
        );
        let combined = || SigningRent {
            proposed: Some(85_000),
            previous: Some(90_000),
            initial_scheduled: None,
            plan_rewrite: true,
            effective: true,
        };
        assert!(
            !original
                .signing_plan_rewrite("empty", Some(1), combined())
                .unwrap()
        );
        assert!(
            DepositBasis::declared(85_000, "empty", Some(1))
                .signing_plan_rewrite("empty", Some(1), combined())
                .unwrap()
        );
        let no_amendment = SigningRent {
            effective: false,
            ..combined()
        };
        assert!(
            original
                .signing_plan_rewrite("empty", Some(1), no_amendment)
                .is_err()
        );
        let matching_amount = || SigningRent {
            proposed: Some(90_000),
            previous: Some(90_000),
            initial_scheduled: None,
            plan_rewrite: true,
            effective: false,
        };
        assert!(
            DepositBasis::declared(90_000, "other", Some(1))
                .signing_plan_rewrite("empty", Some(1), matching_amount())
                .is_err()
        );
        assert!(
            original
                .signing_plan_rewrite("empty", Some(3), matching_amount())
                .is_err()
        );
        assert!(
            original
                .signing_plan_rewrite("empty", Some(1), matching_amount())
                .unwrap()
        );
    }

    #[test]
    fn deposit_alert_requires_authoritative_key_and_an_explicit_current_confirmation() {
        let keys = date("2026-11-30").unwrap();
        let today = date("2026-12-31").unwrap().unwrap();
        let mut facts = Facts::from_iter(
            [
                ("same", "yes"),
                ("received", "100"),
                ("deductions", "0"),
                ("deposit_state", "pending"),
                ("deposit_keys", "2026-11-30"),
            ]
            .map(|(k, v)| (k.into(), v.into())),
        );
        assert!(deposit_basis(&facts, None, today).unwrap().is_none());
        assert_eq!(
            deposit_basis(&facts, keys, today).unwrap(),
            Some((date("2026-12-30").unwrap().unwrap(), 10_000))
        );
        assert!(current_deposit_confirmation(&facts, keys));
        assert!(!current_deposit_confirmation(
            &facts,
            date("2026-11-29").unwrap()
        ));
        facts.insert("keys".into(), "2026-11-29".into());
        assert!(deposit_basis(&facts, keys, today).unwrap().is_none());
        facts.remove("keys");
        facts.remove("same");
        assert!(deposit_basis(&facts, keys, today).unwrap().is_none());
        facts.insert("same".into(), "yes".into());
        facts.insert("deductions".into(), "10".into());
        assert!(deposit_basis(&facts, keys, today).unwrap().is_none());
        facts.insert("proof_DeductionProof".into(), "yes".into());
        assert!(deposit_basis(&facts, keys, today).unwrap().is_some());
        facts.insert("deposit_state".into(), "returned".into());
        facts.insert("deposit_returned_on".into(), "2026-12-28".into());
        facts.insert("deposit_returned_amount".into(), "90".into());
        facts.insert("deposit_reference".into(), "virement fictif".into());
        assert!(
            repayment_verified(
                &facts,
                keys,
                date("2025-01-01").unwrap().unwrap(),
                today,
                9_000
            )
            .unwrap()
        );
        facts.insert("deposit_returned_on".into(), "2024-01-01".into());
        assert!(
            !repayment_verified(
                &facts,
                keys,
                date("2025-01-01").unwrap().unwrap(),
                today,
                9_000
            )
            .unwrap()
        );
        facts.insert("deposit_returned_on".into(), "2027-01-01".into());
        assert!(
            !repayment_verified(
                &facts,
                keys,
                date("2025-01-01").unwrap().unwrap(),
                today,
                9_000
            )
            .unwrap()
        );
    }
}
