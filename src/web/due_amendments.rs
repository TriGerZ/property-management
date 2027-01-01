//! Correct a single recorded due without rewriting the lease or protected evidence.
use super::{
    AppError, Form, NaiveDate, Path, PgPool, Redirect, Result, State, cents, check_due, lock_due,
    required, valid_charge_type,
};
use serde::Deserialize;
use sqlx::{FromRow, PgConnection};

#[derive(FromRow)]
pub(super) struct Snapshot {
    pub(super) version: String,
    pub(super) rent_cents: i64,
    pub(super) charges_cents: i64,
    pub(super) charge_type: String,
    pub(super) due_on: NaiveDate,
    pub(super) identity_confirmed: bool,
    pub(super) ownership: String,
    pub(super) owner_name: String,
    pub(super) owner_address: String,
    pub(super) rental_address: String,
    pub(super) tenant_name: String,
    pub(super) tenant_address: String,
    pub(super) active_credit: bool,
    pub(super) credit_history: bool,
    protected: bool,
    has_amendments: bool,
}

// Check the due and both original and revised credit links. Share the exact
// token expression with reallocation targets (the rent_dues alias is d).
macro_rules! due_version_sql {
    () => {
        "concat(d.id,':',d.xmin::text,':',coalesce((SELECT max(id) FROM payments p WHERE p.due_id=d.id),0),
    ':',coalesce((SELECT max(id) FROM payment_changes c WHERE c.from_due=d.id OR c.due_id=d.id),0))"
    };
}
pub(super) use due_version_sql;

// Even a reversed or reallocated credit preserves the original owner's provenance.
const SNAPSHOT: &str = concat!(
    "SELECT ",
    due_version_sql!(),
    " version,d.rent_cents,d.charges_cents,
    coalesce(d.charge_type,'') charge_type,d.due_on,d.identity_confirmed,d.ownership,
    coalesce(d.owner_name,'') owner_name,coalesce(d.owner_address,'') owner_address,
    d.rental_address,d.tenant_name,d.tenant_address,
    EXISTS(SELECT FROM allocated_payments p WHERE p.due_id=d.id) active_credit,
    (EXISTS(SELECT FROM payments p WHERE p.due_id=d.id) OR EXISTS(SELECT FROM payment_changes c
       WHERE c.from_due=d.id OR c.due_id=d.id)) credit_history,
    (d.cancelled_at IS NOT NULL OR d.reconciliation_required
     OR EXISTS(SELECT FROM receipts r WHERE r.due_id=d.id)
     OR EXISTS(SELECT FROM payment_receipt_ledger l WHERE l.due_id=d.id AND l.receipt_issued)) protected,
    EXISTS(SELECT FROM due_snapshot_changes h WHERE h.due_id=d.id) has_amendments
    FROM rent_dues d WHERE d.id=$1"
);

impl Snapshot {
    pub(super) fn identity(&self) -> super::corrections::Identity {
        super::corrections::Identity {
            identity_confirmed: self.identity_confirmed,
            tenant_name: self.tenant_name.clone(),
            tenant_address: self.tenant_address.clone(),
            rental_address: self.rental_address.clone(),
            ownership: self.ownership.clone(),
            owner_name: self.owner_name.clone(),
            owner_address: self.owner_address.clone(),
        }
    }

    pub(super) fn can_terms(&self) -> bool {
        !self.protected && !self.active_credit
    }

    pub(super) fn can_identity(&self) -> bool {
        !self.protected && self.identity_confirmed
    }
}

#[derive(FromRow)]
pub(super) struct Audit {
    pub(super) due_id: i64,
    pub(super) kind: String,
    pub(super) reason: String,
    pub(super) changed_on: NaiveDate,
    pub(super) old_rent: i64,
    pub(super) new_rent: i64,
    pub(super) old_charges: i64,
    pub(super) new_charges: i64,
    pub(super) old_date: NaiveDate,
    pub(super) new_date: NaiveDate,
    pub(super) old_mode: String,
    pub(super) new_mode: String,
    pub(super) old_parties: String,
    pub(super) new_parties: String,
}

impl Audit {
    pub(super) fn before(&self) -> String {
        if self.kind == "terms" {
            format!(
                "Loyer : {} · Charges : {} · {} · Date d’exigibilité : {}",
                crate::receipt::money(self.old_rent),
                crate::receipt::money(self.old_charges),
                mode_label(&self.old_mode),
                self.old_date.format("%d/%m/%Y")
            )
        } else {
            self.old_parties.clone()
        }
    }

    pub(super) fn after(&self) -> String {
        if self.kind == "terms" {
            format!(
                "Loyer : {} · Charges : {} · {} · Date d’exigibilité : {}",
                crate::receipt::money(self.new_rent),
                crate::receipt::money(self.new_charges),
                mode_label(&self.new_mode),
                self.new_date.format("%d/%m/%Y")
            )
        } else {
            self.new_parties.clone()
        }
    }
}

fn mode_label(mode: &str) -> &'static str {
    match mode {
        "provisions" => "Provisions",
        "flat" => "Forfait",
        _ => "Mode non renseigné",
    }
}

const AUDIT: &str = "SELECT a.due_id,a.kind,a.reason,a.recorded_at::date changed_on,
    (a.before_state->>'rent_cents')::bigint old_rent,(a.after_state->>'rent_cents')::bigint new_rent,
    (a.before_state->>'charges_cents')::bigint old_charges,(a.after_state->>'charges_cents')::bigint new_charges,
    (a.before_state->>'due_on')::date old_date,(a.after_state->>'due_on')::date new_date,
    coalesce(a.before_state->>'charge_type','') old_mode,coalesce(a.after_state->>'charge_type','') new_mode,
    concat_ws(' · ',CASE a.before_state->>'ownership' WHEN 'sci' THEN 'SCI' ELSE 'En propre' END,
      a.before_state->>'owner_name',a.before_state->>'owner_address',a.before_state->>'tenant_name',
      a.before_state->>'tenant_address',a.before_state->>'rental_address') old_parties,
    concat_ws(' · ',CASE a.after_state->>'ownership' WHEN 'sci' THEN 'SCI' ELSE 'En propre' END,
      a.after_state->>'owner_name',a.after_state->>'owner_address',a.after_state->>'tenant_name',
      a.after_state->>'tenant_address',a.after_state->>'rental_address') new_parties
    FROM due_snapshot_changes a JOIN rent_dues d ON d.id=a.due_id
    WHERE ($1::bigint IS NULL OR a.due_id=$1)
    AND ($2::bigint IS NULL OR (d.lease_id=$2 AND d.cancelled_at IS NOT NULL))
    ORDER BY a.id DESC";

pub(super) async fn audits(
    pool: &PgPool,
    due_id: Option<i64>,
    lease_id: Option<i64>,
) -> Result<Vec<Audit>> {
    Ok(sqlx::query_as(AUDIT)
        .bind(due_id)
        .bind(lease_id)
        .fetch_all(pool)
        .await?)
}

#[derive(Default)]
pub(super) struct Amendments {
    pub(super) current: Option<Snapshot>,
    pub(super) audit: Vec<Audit>,
}

impl Amendments {
    pub(super) fn version(&self) -> &str {
        self.current.as_ref().map_or("", |s| s.version.as_str())
    }
}

#[derive(Deserialize)]
pub struct IssuanceVersion {
    version: Option<String>,
}

impl IssuanceVersion {
    fn matches(&self, s: &Snapshot) -> bool {
        match self.version.as_deref() {
            Some(version) => version == s.version,
            None => !s.has_amendments,
        }
    }

    pub(super) async fn verify(&self, db: &mut PgConnection, id: i64) -> Result<()> {
        let s: Snapshot = sqlx::query_as(SNAPSHOT).bind(id).fetch_one(db).await?;
        if !self.matches(&s) {
            return Err(AppError::Invalid(
                "Les données de l’échéance ont changé. Vérifiez le décompte et les coordonnées puis relancez la génération.",
            ));
        }
        Ok(())
    }
}

// Payment entry and reallocation always require the exact observed snapshot.
// The caller holds the due lock before reading this version.
pub(super) async fn verify_payment_version(
    db: &mut PgConnection,
    id: i64,
    observed: &str,
) -> Result<()> {
    let current: Snapshot = sqlx::query_as(SNAPSHOT).bind(id).fetch_one(db).await?;
    if current.version != observed {
        return Err(AppError::Invalid(
            "L’échéance a changé. Vérifiez le nouveau décompte et les coordonnées avant de ressaisir le paiement.",
        ));
    }
    Ok(())
}

pub(super) async fn review(pool: &PgPool, id: i64) -> Result<Amendments> {
    Ok(Amendments {
        current: sqlx::query_as(SNAPSHOT)
            .bind(id)
            .fetch_optional(pool)
            .await?,
        audit: audits(pool, Some(id), None).await?,
    })
}

#[derive(Deserialize)]
pub struct Amendment {
    kind: String,
    version: String,
    reason: String,
    #[serde(default)]
    rent: String,
    #[serde(default)]
    charges: String,
    #[serde(default)]
    charge_type: String,
    #[serde(default)]
    due_on: String,
    #[serde(default)]
    tenant_name: String,
    #[serde(default)]
    tenant_address: String,
    #[serde(default)]
    rental_address: String,
    #[serde(default)]
    ownership: String,
    #[serde(default)]
    owner_name: String,
    #[serde(default)]
    owner_address: String,
}

impl Amendment {
    fn terms(&self, before: &Snapshot) -> Result<(i64, i64, NaiveDate, Option<&str>)> {
        if !before.can_terms() {
            return Err(AppError::Invalid(
                "Les montants et la date d’exigibilité sont protégés par un versement ou un document. Vérifiez le rapprochement avant toute modification.",
            ));
        }
        let rent = cents(&self.rent)?;
        let charges = cents(&self.charges)?;
        check_due(rent, charges)?;
        let date = self
            .due_on
            .parse::<NaiveDate>()
            .map_err(|_| AppError::Invalid("Date d’exigibilité invalide"))?;
        let mode = if self.charge_type.is_empty() && before.charge_type.is_empty() {
            None // Preserve an unknown legacy mode unless explicitly established.
        } else {
            Some(valid_charge_type(&self.charge_type)?)
        };
        if (rent, charges, date, mode.unwrap_or(""))
            == (
                before.rent_cents,
                before.charges_cents,
                before.due_on,
                before.charge_type.as_str(),
            )
        {
            return Err(AppError::Invalid("Aucune modification de l’échéance."));
        }
        Ok((rent, charges, date, mode))
    }

    fn parties(&self, before: &Snapshot) -> Result<[&str; 6]> {
        if !before.can_identity() {
            return Err(AppError::Invalid(
                "Les coordonnées ne peuvent pas être rectifiées après émission d’un document ou sur un décompte protégé.",
            ));
        }
        if !matches!(self.ownership.as_str(), "personal" | "sci") {
            return Err(AppError::Invalid("Vérifiez la détention du bien."));
        }
        let proposed = [
            required(&self.tenant_name)?,
            required(&self.tenant_address)?,
            required(&self.rental_address)?,
            self.ownership.as_str(),
            required(&self.owner_name)?,
            required(&self.owner_address)?,
        ];
        let saved = [
            before.tenant_name.as_str(),
            before.tenant_address.as_str(),
            before.rental_address.as_str(),
            before.ownership.as_str(),
            before.owner_name.as_str(),
            before.owner_address.as_str(),
        ];
        if proposed == saved {
            return Err(AppError::Invalid("Aucune modification des coordonnées."));
        }
        if before.credit_history && proposed[2..] != saved[2..] {
            return Err(AppError::Invalid(
                "Un versement est rattaché à cette échéance dans son historique. Seuls le nom et l’adresse postale des locataires peuvent être rectifiés ; le logement et le bailleur restent inchangés.",
            ));
        }
        Ok(proposed)
    }
}

async fn amend_locked(db: &mut PgConnection, id: i64, form: &Amendment) -> Result<()> {
    if form.kind == "terms" {
        // Compliance reviews, due creation and departure establish their
        // charge context under the lease lock. Take it before the due lock,
        // in the same order as departure. Identity/payment edits do not
        // change the mode evidence and keep their existing due-only locking.
        sqlx::query("SELECT l.id FROM leases l JOIN rent_dues d ON d.lease_id=l.id WHERE d.id=$1 FOR UPDATE OF l")
            .bind(id).fetch_optional(&mut *db).await?.ok_or(AppError::Missing)?;
    }
    // All payment, document, transfer and departure operations take this same due lock.
    if lock_due(db, id).await? {
        return Err(AppError::Invalid(
            "Quittance déjà émise ; conservez le document original.",
        ));
    }
    let before: Snapshot = sqlx::query_as(SNAPSHOT)
        .bind(id)
        .fetch_one(&mut *db)
        .await?;
    if before.version != form.version {
        return Err(AppError::Invalid(
            "L’échéance a changé. Rechargez la page et vérifiez les données avant de recommencer.",
        ));
    }
    let reason = required(&form.reason)?;
    // The original and changed snapshots are captured by the same SQL statement.
    // The materialized read sees the pre-update row, the RETURNING row the result.
    match form.kind.as_str() {
        "terms" => {
            let (rent, charges, date, mode) = form.terms(&before)?;
            sqlx::query(
                "WITH original AS MATERIALIZED (SELECT to_jsonb(d) snapshot FROM rent_dues d WHERE d.id=$1),
                 changed AS (UPDATE rent_dues SET rent_cents=$4,charges_cents=$5,due_on=$6,charge_type=$7
                     WHERE id=$1 RETURNING *)
                 INSERT INTO due_snapshot_changes(due_id,kind,reason,before_state,after_state)
                 SELECT $1,$2,$3,original.snapshot,to_jsonb(changed) FROM original,changed",
            )
                .bind(id)
                .bind(&form.kind)
                .bind(reason)
                .bind(rent)
                .bind(charges)
                .bind(date)
                .bind(mode)
                .execute(db)
                .await?;
        }
        "identity" => {
            let [tenant, postal, rental, ownership, owner, address] = form.parties(&before)?;
            sqlx::query(
                "WITH original AS MATERIALIZED (SELECT to_jsonb(d) snapshot FROM rent_dues d WHERE d.id=$1),
                 changed AS (UPDATE rent_dues SET tenant_name=$4,tenant_address=$5,rental_address=$6,
                     ownership=$7,owner_name=$8,owner_address=$9 WHERE id=$1 RETURNING *)
                 INSERT INTO due_snapshot_changes(due_id,kind,reason,before_state,after_state)
                 SELECT $1,$2,$3,original.snapshot,to_jsonb(changed) FROM original,changed",
            )
                .bind(id)
                .bind(&form.kind)
                .bind(reason)
                .bind(tenant)
                .bind(postal)
                .bind(rental)
                .bind(ownership)
                .bind(owner)
                .bind(address)
                .execute(db)
                .await?;
        }
        _ => return Err(AppError::Invalid("Rectification inconnue.")),
    }
    Ok(())
}

pub async fn amend(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(form): Form<Amendment>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    amend_locked(&mut tx, id, &form).await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/rent/{id}#due-amendments")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Snapshot {
        Snapshot {
            version: "10".into(),
            rent_cents: 90000,
            charges_cents: 10000,
            charge_type: "provisions".into(),
            due_on: "2025-01-05".parse().unwrap(),
            identity_confirmed: true,
            ownership: "personal".into(),
            owner_name: "Bailleur fictif".into(),
            owner_address: "Rue fictive".into(),
            rental_address: "Logement fictif".into(),
            tenant_name: "Locataire fictif".into(),
            tenant_address: "Logement fictif".into(),
            active_credit: false,
            credit_history: false,
            protected: false,
            has_amendments: false,
        }
    }

    fn form() -> Amendment {
        Amendment {
            kind: "terms".into(),
            version: "10".into(),
            reason: "Erreur de saisie".into(),
            rent: "850".into(),
            charges: "125".into(),
            charge_type: "flat".into(),
            due_on: "2025-01-06".into(),
            tenant_name: "Locataire corrigé".into(),
            tenant_address: "Logement fictif".into(),
            rental_address: "Logement fictif".into(),
            ownership: "personal".into(),
            owner_name: "Bailleur fictif".into(),
            owner_address: "Rue fictive".into(),
        }
    }

    #[test]
    fn terms_validate_amount_date_and_protect_documents_and_credits() {
        let mut s = snapshot();
        let mut f = form();
        assert_eq!(
            f.terms(&s).unwrap(),
            (85000, 12500, "2025-01-06".parse().unwrap(), Some("flat"))
        );
        s.active_credit = true;
        assert!(f.terms(&s).is_err());
        s.active_credit = false;
        s.protected = true;
        assert!(f.terms(&s).is_err());
        s.protected = false;
        f.rent = "-1".into();
        assert!(f.terms(&s).is_err());
        f.rent = "850".into();
        f.due_on = "bad".into();
        assert!(f.terms(&s).is_err());
        f.due_on = "2025-01-06".into();
        f.charge_type.clear();
        assert!(f.terms(&s).is_err());
        s.charge_type.clear();
        assert!(f.terms(&s).unwrap().3.is_none());
    }
    #[test]
    fn issuance_requires_current_version_of_amended_due() {
        let mut s = snapshot();
        let missing = IssuanceVersion { version: None };
        let observed = IssuanceVersion {
            version: Some(s.version.clone()),
        };
        assert!(missing.matches(&s));
        assert!(observed.matches(&s));
        s.has_amendments = true;
        s.version = "11".into();
        assert!(!missing.matches(&s));
        assert!(!observed.matches(&s));
        let current = IssuanceVersion {
            version: Some(s.version.clone()),
        };
        assert!(current.matches(&s));
        assert_eq!(s.identity().tenant_name, s.tenant_name);
        let amendments = Amendments {
            current: Some(s),
            audit: vec![],
        };
        assert_eq!(amendments.version(), "11");
        assert_eq!(Amendments::default().version(), "");
    }

    #[test]
    fn audit_formats_both_versions_and_keeps_unknown_modes_explicit() {
        let day = "2025-01-05".parse().unwrap();
        let mut a = Audit {
            due_id: 1,
            kind: "terms".into(),
            reason: "Fact checked".into(),
            changed_on: day,
            old_rent: 90000,
            new_rent: 85000,
            old_charges: 10000,
            new_charges: 12500,
            old_date: day,
            new_date: "2025-01-06".parse().unwrap(),
            old_mode: "".into(),
            new_mode: "flat".into(),
            old_parties: "Original".into(),
            new_parties: "Corrected".into(),
        };
        assert!(a.before().contains("Mode non renseigné"));
        assert!(a.before().contains("05/01/2025"));
        assert!(a.after().contains("Forfait"));
        assert!(a.after().contains("06/01/2025"));
        a.new_mode = "provisions".into();
        assert!(a.after().contains("Provisions"));
        a.kind = "identity".into();
        assert_eq!(a.before(), "Original");
        assert_eq!(a.after(), "Corrected");
    }

    #[test]
    fn confirmed_identity_never_moves_the_owner_of_historic_credits() {
        let mut s = snapshot();
        let mut f = form();
        assert!(f.parties(&s).is_ok());
        s.credit_history = true;
        assert!(f.parties(&s).is_ok()); // tenant spelling may be corrected before issue
        f.ownership = "sci".into();
        assert!(f.parties(&s).is_err());
        s.credit_history = false;
        assert!(f.parties(&s).is_ok());
        s.identity_confirmed = false;
        assert!(f.parties(&s).is_err());
        s.identity_confirmed = true;
        s.protected = true;
        assert!(f.parties(&s).is_err());
    }
}
