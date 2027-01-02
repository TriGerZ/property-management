//! Contract facts, terms validation and the authoritative review projection.
use super::super::{AppError, LeaseForm as Wizard, Result};
use chrono::NaiveDate;
use property_management::obligations::{Lease, Review, energy_class};
use std::collections::BTreeMap;

pub(super) fn regime(kind: &str, shared: bool) -> Option<Lease> {
    match (kind, shared) {
        ("empty", false) => Some(Lease::Unfurnished),
        ("empty", true) => Some(Lease::UnfurnishedColocation),
        ("furnished", _) => Some(Lease::Furnished),
        _ => None,
    }
}

pub(super) fn date(value: &str) -> Result<Option<NaiveDate>> {
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse()
        .map(Some)
        .map_err(|_| AppError::Invalid("Date invalide."))
}

pub(in crate::web) struct Terms {
    pub shared: bool,
    pub advance: Option<i16>,
    pub signed: Option<NaiveDate>,
    pub label: Option<String>,
}

impl Terms {
    pub fn parse(f: &Wizard) -> Result<Self> {
        let shared = match f.qualifying_share.as_str() {
            "" => false,
            "yes" if f.kind == "empty" => true,
            _ => return Err(AppError::Invalid("Vérifiez le régime de colocation nue.")),
        };
        let advance = match f.advance_months.as_str() {
            "" => None,
            "1" | "2" | "3" => f.advance_months.parse().ok(),
            _ => return Err(AppError::Invalid("Périodicité invalide.")),
        };
        let signed = date(&f.signed_on)?;
        let label = match f.energy_class.as_bytes() {
            [] => None,
            [b'A'..=b'G'] if signed.is_some() => Some(f.energy_class.clone()),
            _ => {
                return Err(AppError::Invalid(
                    "Précisez la date de signature et une classe DPE de A à G.",
                ));
            }
        };
        Ok(Self {
            shared,
            advance,
            signed,
            label,
        })
    }

    pub fn charge_mode(&self, kind: &str, mode: &str) -> Result<()> {
        if let Some(lease) = regime(kind, self.shared)
            && mode == "flat"
            && !lease.allows_flat_charges()
        {
            return Err(AppError::Invalid(
                "Forfait interdit en location nue hors colocation éligible. Choisissez les provisions.",
            ));
        }
        Ok(())
    }

    pub fn energy(&self, kind: &str) -> Result<()> {
        if regime(kind, self.shared).is_some()
            && let Some(day) = self.signed
            && energy_class(day, self.label.as_deref().and_then(|v| v.chars().next()))
                == Review::Required
        {
            return Err(AppError::Invalid(
                "Classe DPE incompatible avec une nouvelle location à cette date en métropole.",
            ));
        }
        Ok(())
    }
}

pub(super) type Facts = BTreeMap<String, String>;

#[derive(sqlx::FromRow)]
pub(super) struct Contract {
    pub(super) id: i64,
    pub(super) property_id: i64,
    pub(super) tenant_name: String,
    pub(super) property_label: String,
    pub(super) property_ownership: String,
    pub(super) kind: String,
    pub(super) charge_type: String,
    pub(super) terms_on: NaiveDate,
    pub(super) charge_period_ambiguous: bool,
    pub(super) unknown_due_mode: bool,
    pub(super) charge_context: String,
    pub(super) rent_cents: Option<i64>,
    pub(super) deposit_cents: Option<i64>,
    pub(super) deposit_basis_rent_cents: Option<i64>,
    pub(super) deposit_basis_kind: Option<String>,
    pub(super) deposit_basis_advance_months: Option<i16>,
    pub(super) deposit_basis_provisional: bool,
    pub(super) qualifying_share: bool,
    pub(super) advance_months: Option<i16>,
    pub(super) signed_on: Option<NaiveDate>,
    pub(super) energy_class: Option<String>,
    pub(super) revision: i64,
    pub(super) today: NaiveDate,
    pub(super) keys_returned_on: Option<NaiveDate>,
    pub(super) start_on: NaiveDate,
}

impl Contract {
    pub(super) fn charge_context_token(&self) -> String {
        // Historical evidence can change without altering the lease row or
        // current term interval. The projection also includes a due fingerprint
        // with terms-amendment revisions, preventing a mode ABA from reviving a form.
        format!(
            "{}:{}:{}",
            self.charge_context,
            self.charge_period_ambiguous,
            self.start_on > self.today
        )
    }

    pub(super) fn charge_context_matches(&self, submitted: Option<&str>) -> bool {
        // Every review must observe the applicable mode. An older form without
        // this token cannot overwrite evidence, even on a lease without history.
        submitted.is_some_and(|value| value == self.charge_context_token())
    }
}

pub(super) async fn contract(db: &mut sqlx::PgConnection, id: i64) -> Result<Contract> {
    Ok(sqlx::query_as(concat!("SELECT l.id,l.property_id,l.tenant_name,p.label property_label,p.ownership property_ownership,coalesce(l.kind,'') kind,coalesce(effective.charge_type,'') charge_type,effective.rent_cents,l.deposit_cents,l.deposit_basis_rent_cents,l.deposit_basis_kind,l.deposit_basis_advance_months,l.deposit_basis_provisional,l.qualifying_share,l.advance_months,l.signed_on,l.energy_class,
    reference.day terms_on,(EXISTS(SELECT FROM lease_term_history earlier WHERE earlier.lease_id=l.id AND earlier.valid_until>l.start_on AND earlier.valid_until<=reference.day AND earlier.charge_type IS DISTINCT FROM effective.charge_type)
    OR evidence.ambiguous) charge_period_ambiguous,evidence.unknown_mode unknown_due_mode,
    concat(l.xmin::text,':',coalesce(h.valid_until::text,'-'),':',coalesce(effective.charge_type,'-'),':',evidence.revision) charge_context,
    coalesce((SELECT max(id) FROM lease_reviews WHERE lease_id=$1),0) revision,current_date today,l.keys_returned_on,l.start_on FROM leases l JOIN properties p ON p.id=l.property_id", crate::web::lease_terms::effective_terms_join!(), "
    CROSS JOIN LATERAL (
        SELECT coalesce(bool_or(d.charge_type IS NULL OR d.charge_type IS DISTINCT FROM effective.charge_type),false) ambiguous,
        coalesce(bool_or(d.charge_type IS NULL),false) unknown_mode,
        encode(sha256(convert_to(coalesce(string_agg(concat(d.id,':',coalesce(d.charge_type,'-'),':',
            coalesce((SELECT max(c.id) FROM due_snapshot_changes c WHERE c.due_id=d.id AND c.kind='terms'),0)), ',' ORDER BY d.id),''),'UTF8')),'hex') revision
        FROM rent_dues d WHERE d.lease_id=l.id AND d.cancelled_at IS NULL AND d.period_start<=reference.day AND d.period_end>=l.start_on
    ) evidence WHERE l.id=$1"))
        .bind(id).fetch_one(db).await?)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::example_contract;

    #[test]
    fn effective_charge_context_invalidates_boundary_and_stale_review() {
        let mut lease = example_contract("furnished");
        assert!(!lease.charge_context_matches(None));
        assert!(!lease.charge_context_matches(Some("1:2026-12-01:flat:false:false")));
        assert!(lease.charge_context_matches(Some("1:-:provisions:false:false")));
        lease.start_on = lease.today.succ_opt().unwrap();
        assert!(!lease.charge_context_matches(Some("1:-:provisions:false:false")));
        lease.start_on = lease.today;
        lease.charge_context = "1:-:flat".into();
        assert!(!lease.charge_context_matches(Some("1:-:provisions:false:false")));
    }
}
