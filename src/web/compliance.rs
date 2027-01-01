//! Server-side lease checks and operator reviews. No automatic ledger changes.
use super::forms::Draft;
use super::{
    AppError, Form, Html, LeaseForm as Wizard, Path, PgPool, Redirect, Result, State, Template,
    cents, required,
};
use chrono::NaiveDate;
use property_management::obligations::*;
use std::collections::BTreeMap;

fn regime(kind: &str, shared: bool) -> Option<Lease> {
    match (kind, shared) {
        ("empty", false) => Some(Lease::Unfurnished),
        ("empty", true) => Some(Lease::UnfurnishedColocation),
        ("furnished", _) => Some(Lease::Furnished),
        _ => None,
    }
}

fn date(value: &str) -> Result<Option<NaiveDate>> {
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse()
        .map(Some)
        .map_err(|_| AppError::Invalid("Date invalide."))
}

pub(super) struct Terms {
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

/// Contract facts at the constitution of the deposit, not the current
/// schedule. A missing advance frequency gives only an upper bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DepositBasis {
    pub rent: i64,
    pub kind: String,
    pub advance: Option<i16>,
}

pub(super) struct SigningRent {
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

    fn cap(&self) -> Option<u64> {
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
pub(super) struct DepositCorrection {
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
pub(super) fn validate_deposit_change(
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
struct DepositBasisChange {
    old_rent_cents: Option<i64>,
    old_kind: Option<String>,
    old_advance_months: Option<i16>,
    old_deposit_cents: Option<i64>,
    old_provisional: bool,
    new_rent_cents: i64,
    new_kind: String,
    new_advance_months: Option<i16>,
    new_deposit_cents: Option<i64>,
    reason: String,
    changed_on: NaiveDate,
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
    fn before(&self) -> String {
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
    fn after(&self) -> String {
        Self::label(
            Some(self.new_rent_cents),
            Some(&self.new_kind),
            self.new_advance_months,
            self.new_deposit_cents,
        )
    }
}

type Facts = BTreeMap<String, String>;

#[derive(sqlx::FromRow)]
struct Contract {
    id: i64,
    property_id: i64,
    tenant_name: String,
    property_label: String,
    property_ownership: String,
    kind: String,
    charge_type: String,
    terms_on: NaiveDate,
    charge_period_ambiguous: bool,
    unknown_due_mode: bool,
    charge_context: String,
    rent_cents: Option<i64>,
    deposit_cents: Option<i64>,
    deposit_basis_rent_cents: Option<i64>,
    deposit_basis_kind: Option<String>,
    deposit_basis_advance_months: Option<i16>,
    deposit_basis_provisional: bool,
    qualifying_share: bool,
    advance_months: Option<i16>,
    signed_on: Option<NaiveDate>,
    energy_class: Option<String>,
    revision: i64,
    today: NaiveDate,
    keys_returned_on: Option<NaiveDate>,
    start_on: NaiveDate,
}

impl Contract {
    fn charge_context_token(&self) -> String {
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

    fn charge_context_matches(&self, submitted: Option<&str>) -> bool {
        // Every review must observe the applicable mode. An older form without
        // this token cannot overwrite evidence, even on a lease without history.
        submitted.is_some_and(|value| value == self.charge_context_token())
    }
}

async fn contract(db: &mut sqlx::PgConnection, id: i64) -> Result<Contract> {
    Ok(sqlx::query_as(concat!("SELECT l.id,l.property_id,l.tenant_name,p.label property_label,p.ownership property_ownership,coalesce(l.kind,'') kind,coalesce(effective.charge_type,'') charge_type,effective.rent_cents,l.deposit_cents,l.deposit_basis_rent_cents,l.deposit_basis_kind,l.deposit_basis_advance_months,l.deposit_basis_provisional,l.qualifying_share,l.advance_months,l.signed_on,l.energy_class,
    reference.day terms_on,(EXISTS(SELECT FROM lease_term_history earlier WHERE earlier.lease_id=l.id AND earlier.valid_until>l.start_on AND earlier.valid_until<=reference.day AND earlier.charge_type IS DISTINCT FROM effective.charge_type)
    OR evidence.ambiguous) charge_period_ambiguous,evidence.unknown_mode unknown_due_mode,
    concat(l.xmin::text,':',coalesce(h.valid_until::text,'-'),':',coalesce(effective.charge_type,'-'),':',evidence.revision) charge_context,
    coalesce((SELECT max(id) FROM lease_reviews WHERE lease_id=$1),0) revision,current_date today,l.keys_returned_on,l.start_on FROM leases l JOIN properties p ON p.id=l.property_id", super::lease_terms::effective_terms_join!(), "
    CROSS JOIN LATERAL (
        SELECT coalesce(bool_or(d.charge_type IS NULL OR d.charge_type IS DISTINCT FROM effective.charge_type),false) ambiguous,
        coalesce(bool_or(d.charge_type IS NULL),false) unknown_mode,
        encode(sha256(convert_to(coalesce(string_agg(concat(d.id,':',coalesce(d.charge_type,'-'),':',
            coalesce((SELECT max(c.id) FROM due_snapshot_changes c WHERE c.due_id=d.id AND c.kind='terms'),0)), ',' ORDER BY d.id),''),'UTF8')),'hex') revision
        FROM rent_dues d WHERE d.lease_id=l.id AND d.cancelled_at IS NULL AND d.period_start<=reference.day AND d.period_end>=l.start_on
    ) evidence WHERE l.id=$1"))
        .bind(id).fetch_one(db).await?)
}

pub async fn review(State(pool): State<PgPool>, Path(id): Path<i64>) -> Result<Html<String>> {
    review_with_draft(pool, id, Draft::default()).await
}

pub(super) async fn review_with_draft(pool: PgPool, id: i64, draft: Draft) -> Result<Html<String>> {
    let mut db = pool.acquire().await?;
    let lease = contract(&mut db, id).await?;
    let facts = sqlx::query_as::<_, (String, String)>(
        "SELECT key,value FROM lease_reviews, jsonb_each_text(facts) WHERE id=$1",
    )
    .bind(lease.revision)
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect();
    let mut page = build(lease, &facts)?;
    if draft.active()
        && draft.value("revision", "") == page.lease.revision.to_string()
        && draft.value("lease_keys_on", "") == page.keys_label()
        && page
            .lease
            .charge_context_matches(Some(&draft.value("charge_context", "")))
    {
        // Only controls in the saved revision may retain submitted values.
        // Recompute legal alerts only after the corrected review is saved.
        for group in &mut page.groups {
            for field in &mut group.fields {
                let value = draft.value(&field.name, &field.value);
                group.reopened |= value != field.value;
                field.value = value;
            }
        }
    }
    page.draft = draft;
    page.deposit_basis_changes = sqlx::query_as(
        "SELECT old_rent_cents,old_kind,old_advance_months,old_deposit_cents,old_provisional,
         new_rent_cents,new_kind,new_advance_months,new_deposit_cents,reason,recorded_at::date changed_on
         FROM lease_deposit_basis_changes WHERE lease_id=$1 ORDER BY id DESC"
    ).bind(id).fetch_all(&mut *db).await?;
    Ok(Html(page.render()?))
}

pub async fn save(
    State(pool): State<PgPool>,
    Path(id): Path<i64>,
    Form(mut facts): Form<Facts>,
) -> Result<Redirect> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM leases WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let lease = contract(&mut tx, id).await?;
    if facts.remove("revision").as_deref() != Some(&lease.revision.to_string()) {
        return Err(AppError::Invalid(
            "Contrôle modifié entre-temps. Rechargez la page.",
        ));
    }
    let submitted_charge_context = facts.remove("charge_context");
    if !lease.charge_context_matches(submitted_charge_context.as_deref()) {
        return Err(AppError::Invalid(
            "Conditions du bail modifiées ou entrées en vigueur. Rechargez le contrôle.",
        ));
    }
    // The manual review has no editable questions. An empty submission from
    // that read-only page must not replace the active factual review.
    if regime(&lease.kind, lease.qualifying_share).is_none() {
        return Err(AppError::Invalid(
            "Ce régime nécessite une vérification manuelle. Aucun contrôle ne peut être enregistré.",
        ));
    }
    let keys_on = lease
        .keys_returned_on
        .map(|day| day.to_string())
        .unwrap_or_default();
    let submitted_key = facts.remove("lease_keys_on");
    let resolution = facts.remove("keys_resolution").unwrap_or_default();
    let deposit_state = facts.get("deposit_state").map_or("", String::as_str);
    if submitted_key.as_deref().is_some_and(|key| key != keys_on)
        || ((!deposit_state.is_empty() || !resolution.is_empty())
            && submitted_key.as_deref() != Some(keys_on.as_str()))
    {
        return Err(AppError::Invalid(
            "Date de remise des clés modifiée. Rechargez le contrôle.",
        ));
    }
    let previous_key: Option<String> = sqlx::query_scalar(
        "SELECT facts->>'keys' FROM lease_reviews WHERE id=$1 AND facts ? 'keys'",
    )
    .bind(lease.revision)
    .fetch_optional(&mut *tx)
    .await?;
    if facts
        .remove("keys")
        .is_some_and(|value| !value.is_empty() && Some(&value) != previous_key.as_ref())
    {
        return Err(AppError::Invalid(
            "Saisissez la remise des clés dans le bail, pas dans le contrôle.",
        ));
    }
    match resolution.as_str() {
        "" => {
            if let Some(key) = previous_key {
                facts.insert("keys".into(), key);
            }
        }
        "use_lease"
            if !keys_on.is_empty() && previous_key.as_deref().is_some_and(|key| key != keys_on) => {
        }
        _ => {
            return Err(AppError::Invalid(
                "Vérifiez la date historique de remise des clés.",
            ));
        }
    }
    // A previous actual repayment cannot silently become an obligation again.
    let previous_repayment: Option<RecordedRepayment> = sqlx::query_as(
        "SELECT coalesce(facts->>'deposit_state',''),coalesce(facts->>'deposit_returned_on',''),coalesce(facts->>'deposit_returned_amount',''),coalesce(facts->>'deposit_reference','') FROM lease_reviews WHERE id=$1",
    )
    .bind(lease.revision)
    .fetch_optional(&mut *tx)
    .await?;
    if repayment_correction_needs_reason(previous_repayment.as_ref(), &facts) {
        return Err(AppError::Invalid(
            "Une restitution a déjà été enregistrée. Indiquez le motif de la correction.",
        ));
    }
    // A previous review may contain provisions reported before an amendment.
    // Missing controls (including a form opened under different terms) do
    // not authorize deletion. An explicit submitted blank remains a correction.
    let previous_charges: Vec<(String, String)> = sqlx::query_as(
        "SELECT key,value FROM lease_reviews, jsonb_each_text(facts) WHERE id=$1 AND key IN ('paid','actual','statement')",
    ).bind(lease.revision).fetch_all(&mut *tx).await?;
    let had_charge_evidence = previous_charges.iter().any(|(_, value)| !value.is_empty());
    if lease.charge_type != "provisions"
        && !lease.charge_period_ambiguous
        && !had_charge_evidence
        && ["paid", "actual", "statement"]
            .into_iter()
            .any(|key| facts.get(key).is_some_and(|value| !value.is_empty()))
    {
        return Err(AppError::Invalid(
            "Aucune période de provisions établie. Vérifiez le mode de charges du bail.",
        ));
    }
    for (key, value) in previous_charges {
        if !value.is_empty() {
            facts.entry(key).or_insert(value);
        }
    }
    if lease.charge_type != "provisions"
        && !lease.charge_period_ambiguous
        && ["paid", "actual", "statement"]
            .into_iter()
            .all(|key| facts.get(key).is_none_or(String::is_empty))
    {
        // Explicitly clearing the last retained declarations must be possible,
        // but no new claims can be created for an all-forfait contract.
        for key in ["paid", "actual", "statement"] {
            facts.remove(key);
        }
    }
    facts.remove("deposit_keys");
    normalize_conditions(&mut facts, lease.keys_returned_on.is_some());
    if !facts.get("deposit_state").is_none_or(String::is_empty) {
        let state = facts.get("deposit_state").map_or("", String::as_str);
        if state == "none_due" {
            if current_key_date(&facts, lease.keys_returned_on, lease.today)?.is_none()
                || reported_deposit_balance(&facts)? != Some(0)
            {
                return Err(AppError::Invalid(
                    "Confirmez la remise des clés, le dépôt reçu et les retenues justifiées pour établir un solde nul.",
                ));
            }
        } else {
            let basis = deposit_basis(&facts, lease.keys_returned_on, lease.today)?;
            let Some((_, balance)) = basis.filter(|(_, balance)| *balance > 0) else {
                return Err(AppError::Invalid(
                    "Confirmez la remise des clés, les états des lieux et le montant réellement dû du dépôt.",
                ));
            };
            if state == "returned"
                && !repayment_verified(
                    &facts,
                    lease.keys_returned_on,
                    lease.start_on,
                    lease.today,
                    balance,
                )?
            {
                return Err(AppError::Invalid(
                    "Indiquez le remboursement intégral réellement effectué, sa date et son justificatif.",
                ));
            }
        }
        facts.insert("deposit_keys".into(), keys_on);
    }
    let page = build(lease, &facts)?;
    let fields = page.groups.iter().flat_map(|group| &group.fields);
    if facts.keys().any(|key| {
        !matches!(key.as_str(), "keys" | "deposit_keys")
            && !fields.clone().any(|field| field.name == *key)
    }) {
        return Err(AppError::Invalid("Champ de contrôle invalide."));
    }
    let (keys, values): (Vec<_>, Vec<_>) = facts.into_iter().unzip();
    sqlx::query(
        "INSERT INTO lease_reviews(lease_id,facts) VALUES($1,jsonb_object($2::text[],$3::text[]))",
    )
    .bind(id)
    .bind(keys)
    .bind(values)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Redirect::to(&format!("/leases/{id}/review")))
}

// Discard only answers made inapplicable by an explicit new declaration.
// Earlier review revisions remain immutable; unknown applicability is not proof.
fn normalize_conditions(facts: &mut Facts, keys_recorded: bool) {
    if facts.get("deposit_state").is_none_or(|v| v != "returned") {
        for name in [
            "deposit_returned_on",
            "deposit_returned_amount",
            "deposit_reference",
        ] {
            facts.remove(name);
        }
    }
    if facts.get("notice").is_none_or(|v| v != "yes") {
        facts.remove("proof_NoticeInformation");
    }
    if facts
        .get("deductions")
        .is_none_or(|v| v.is_empty() || cents(v).ok() == Some(0))
    {
        facts.remove("proof_DeductionProof");
    }
    if !keys_recorded
        && facts.get("leaving").is_none_or(|v| v != "yes")
        && ["keys", "deductions"]
            .iter()
            .all(|key| facts.get(*key).is_none_or(String::is_empty))
    {
        for key in [
            "proof_ExitInspectionAndKeys",
            "proof_ExitInventory",
            "proof_ForwardingAddress",
        ] {
            facts.remove(key);
        }
    }
    for name in ["gas", "electric", "risks", "noise"] {
        if facts.get(name).is_some_and(|v| v == "no") {
            facts.remove(&format!("{name}_on"));
            facts.remove(&format!("{name}_issued"));
            facts.remove(&format!("{name}_until"));
        }
    }
    if facts
        .get("built")
        .and_then(|v| v.parse::<u32>().ok())
        .is_some_and(|year| (1949..=9999).contains(&year))
    {
        facts.remove("lead_issued");
        facts.remove("lead_until");
    }
    if facts.get("repair").is_some_and(|v| v == "none") {
        for name in ["days", "notified", "access"] {
            facts.remove(name);
        }
    }
    if facts.get("renewal").is_none_or(String::is_empty) {
        facts.remove("grade");
    }
}

#[derive(Template)]
#[template(path = "review.html")]
struct ReviewPage {
    lease: Contract,
    groups: Vec<Group>,
    draft: Draft,
    deposit_basis_changes: Vec<DepositBasisChange>,
}

#[derive(Default)]
struct Group {
    title: &'static str,
    fields: Vec<Field>,
    notes: Vec<String>,
    priority: Vec<String>,
    pending: usize,
    reopened: bool,
}

impl Group {
    fn indication_count(&self) -> usize {
        self.notes.len()
    }
}

impl ReviewPage {
    fn keys_label(&self) -> String {
        self.lease
            .keys_returned_on
            .map(|day| day.to_string())
            .unwrap_or_default()
    }

    fn has_priority(&self) -> bool {
        self.groups.iter().any(|group| !group.priority.is_empty())
    }
    fn rent_label(&self) -> String {
        self.lease
            .rent_cents
            .map(crate::receipt::money)
            .unwrap_or_else(|| "À vérifier".into())
    }
    fn deposit_label(&self) -> String {
        self.lease
            .deposit_cents
            .map(crate::receipt::money)
            .unwrap_or_else(|| "À vérifier".into())
    }
    fn signature_label(&self) -> String {
        self.lease
            .signed_on
            .map(|day| day.format("%d/%m/%Y").to_string())
            .unwrap_or_else(|| "À vérifier".into())
    }
}

type Options = &'static [(&'static str, &'static str)];
const YES_NO: Options = &[("yes", "Oui"), ("no", "Non")];
const GRADES: Options = &[
    ("A", "A"),
    ("B", "B"),
    ("C", "C"),
    ("D", "D"),
    ("E", "E"),
    ("F", "F"),
    ("G", "G"),
];
struct Field {
    name: String,
    label: String,
    kind: &'static str,
    value: String,
    options: Options,
}
impl Field {
    fn condition(&self) -> &'static str {
        match self.name.as_str() {
            "grade" => "renewal",
            "lead_issued" | "lead_until" => "built",
            "gas_on" | "gas_issued" | "gas_until" => "gas",
            "electric_on" | "electric_issued" | "electric_until" => "electric",
            "risks_issued" | "risks_until" => "risks",
            "noise_issued" | "noise_until" => "noise",
            "proof_NoticeInformation" => "notice",
            "proof_ExitInspectionAndKeys"
            | "proof_ExitInventory"
            | "proof_ForwardingAddress"
            | "same"
            | "deductions"
            | "deposit_state"
            | "deposit_correction_reason" => "leaving",
            "deposit_returned_on" | "deposit_returned_amount" | "deposit_reference" => {
                "deposit_state"
            }
            "proof_DeductionProof" => "deductions",
            "days" | "notified" | "access" => "repair",
            _ => "",
        }
    }
}

struct Section<'a> {
    facts: &'a Facts,
    group: Group,
}

impl<'a> Section<'a> {
    fn new(facts: &'a Facts, title: &'static str) -> Self {
        Self {
            facts,
            group: Group {
                title,
                ..Group::default()
            },
        }
    }
    fn note(&mut self, text: impl Into<String>) {
        self.group.notes.push(text.into());
    }
    fn priority(&mut self, text: impl Into<String>) {
        self.group.priority.push(text.into());
    }
    fn input(
        &mut self,
        name: &str,
        label: &str,
        kind: &'static str,
        options: Options,
    ) -> Result<&'a str> {
        let value = self.facts.get(name).map_or("", String::as_str);
        if value.len() > 200
            || (!options.is_empty()
                && !value.is_empty()
                && !options.iter().any(|(key, _)| *key == value))
        {
            return Err(AppError::Invalid("Valeur de contrôle invalide."));
        }
        self.group.fields.push(Field {
            name: name.into(),
            label: label.into(),
            kind,
            value: value.into(),
            options,
        });
        Ok(value)
    }
    fn select(&mut self, name: &str, label: &str, options: Options) -> Result<&'a str> {
        self.input(name, label, "select", options)
    }
    fn day(&mut self, name: &str, label: &str) -> Result<Option<NaiveDate>> {
        date(self.input(name, label, "date", &[])?)
    }
    fn number(&mut self, name: &str, label: &str) -> Result<Option<u32>> {
        match self.input(name, label, "number", &[])? {
            "" => Ok(None),
            v => v
                .parse()
                .map(Some)
                .map_err(|_| AppError::Invalid("Nombre entier positif attendu.")),
        }
    }
    fn amount(&mut self, name: &str, label: &str) -> Result<Option<u64>> {
        match self.input(name, label, "text", &[])? {
            "" => Ok(None),
            v => Ok(Some(cents(v)? as u64)),
        }
    }
}

fn deposit_discrepancy(lease: &Contract, facts: &Facts) -> Option<&'static str> {
    let contractual = lease.deposit_cents?;
    let received = cents(facts.get("received")?).ok()?;
    (contractual != received).then_some("Le dépôt contractuel et le montant réellement reçu déclaré diffèrent. Vérifiez les justificatifs ; aucune déclaration de mouvement n’a été modifiée.")
}

fn manual_deposit_notes(lease: &Contract, facts: &Facts) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(contractual) = lease.deposit_cents {
        notes.push(format!(
            "Dépôt contractuel déclaré : {}.",
            crate::receipt::money(contractual)
        ));
    }
    if let Some(received) = facts.get("received").and_then(|value| cents(value).ok()) {
        notes.push(format!(
            "Montant reçu déclaré précédemment : {}.",
            crate::receipt::money(received)
        ));
    }
    if let Some(note) = deposit_discrepancy(lease, facts) {
        notes.push(note.into());
    }
    if facts
        .get("deposit_state")
        .is_some_and(|state| state == "returned")
    {
        notes.push("Restitution déclarée précédemment ; vérifiez les justificatifs sans présumer du solde ni du délai applicable.".into());
        if let Some(amount) = facts
            .get("deposit_returned_amount")
            .and_then(|value| cents(value).ok())
        {
            notes.push(format!(
                "Montant de restitution déclaré précédemment : {}.",
                crate::receipt::money(amount)
            ));
        }
        if let Some(day) = facts
            .get("deposit_returned_on")
            .and_then(|value| date(value).ok().flatten())
        {
            notes.push(format!(
                "Date de restitution déclarée précédemment : {}.",
                day.format("%d/%m/%Y")
            ));
        }
        if let Some(reference) = facts
            .get("deposit_reference")
            .filter(|value| !value.trim().is_empty())
        {
            notes.push(format!("Justificatif déclaré précédemment : {reference}."));
        }
    }
    notes
}

fn build(lease: Contract, facts: &Facts) -> Result<ReviewPage> {
    let Some(kind) = regime(&lease.kind, lease.qualifying_share) else {
        let mut notes =
            vec!["Vérification manuelle nécessaire. Aucun calcul de droit commun appliqué.".into()];
        notes.extend(manual_deposit_notes(&lease, facts));
        return Ok(ReviewPage {
            lease,
            draft: Draft::default(),
            deposit_basis_changes: vec![],
            groups: vec![Group {
                title: "Régime particulier ou inconnu",
                notes,
                ..Group::default()
            }],
        });
    };
    let terms = Terms {
        shared: lease.qualifying_share,
        advance: lease.advance_months,
        signed: lease.signed_on,
        label: lease.energy_class.clone(),
    };
    let mut entry = Section::new(facts, "Contrat et pièce principale");
    if let Err(AppError::Invalid(message)) = terms.charge_mode(&lease.kind, &lease.charge_type) {
        entry.priority(message);
    }
    let basis = DepositBasis::stored(
        lease.deposit_basis_rent_cents,
        lease.deposit_basis_kind.clone(),
        lease.deposit_basis_advance_months,
    );
    if let (Some(basis), Some(deposit)) = (&basis, lease.deposit_cents) {
        let basis_label = if lease.deposit_basis_provisional && lease.start_on > lease.today {
            "Loyer hors charges proposé à la constitution du dépôt (signature non confirmée)"
        } else {
            "Loyer hors charges d’origine déclaré pour le dépôt"
        };
        entry.note(format!(
            "{basis_label} : {}.",
            crate::receipt::money(basis.rent)
        ));
        if let Err(AppError::Invalid(message)) = basis.validate(deposit) {
            entry.priority(message);
        }
        if basis.cap().is_none() || basis.advance.is_none() {
            entry.note(
                "Régime ou périodicité d’origine à vérifier pour confirmer le plafond du dépôt.",
            );
        }
    } else {
        if lease.rent_cents.is_none() || lease.deposit_cents.is_none() {
            entry.note("Loyer ou dépôt à vérifier.");
        }
        entry.note("Conditions d’origine du dépôt ou montant à vérifier à partir du bail. Le loyer actuel ne permet pas de confirmer son plafond.");
    }
    if let Some(note) = deposit_discrepancy(&lease, facts) {
        entry.note(note);
    }
    if terms.advance.is_none() {
        entry.note("Périodicité de paiement à vérifier.");
    }
    if let Err(AppError::Invalid(message)) = terms.energy(&lease.kind) {
        entry.priority(message);
    }
    if terms.signed.is_none() || terms.label.is_none() {
        entry.note("Date de signature ou classe DPE à compléter sur le bail.");
    }
    if kind != Lease::Furnished {
        entry.note(match terms.signed.and_then(lease_form) {
            Some(LeaseForm::January2025) => "Modèle de bail nu du 20 janvier 2025.",
            Some(LeaseForm::October2026) => "Modèle de bail nu du 1er octobre 2026.",
            None => "Vérifiez le modèle officiel à la date de signature.",
        });
    }
    let lessor = match entry.select(
        "lessor",
        "Bailleur",
        &[
            ("family", "Particulier ou SCI familiale"),
            ("company", "Autre personne morale"),
        ],
    )? {
        "family" => Some(Lessor::IndividualOrFamilySci),
        "company" => Some(Lessor::OtherLegalEntity),
        _ => None,
    };
    let months = entry.number("term", "Durée contractuelle (mois)")?;
    if let Some(owner) =
        lessor.or((kind == Lease::Furnished).then_some(Lessor::IndividualOrFamilySci))
    {
        let min = kind.minimum_months(owner);
        entry.note(format!(
            "Durée minimale ordinaire : {min} mois. Le terme ne vaut pas départ."
        ));
        if months.is_some_and(|n| n < min) {
            entry.note("Durée courte : vérifiez la dérogation et ses justificatifs.");
        }
    } else {
        entry.note("Précisez le type de bailleur pour vérifier la durée.");
    }
    let area = entry.amount("area", "Surface de la pièce principale (m²)")?;
    let height = entry.number("height", "Hauteur sous plafond (cm)")?;
    let volume = entry.amount("volume", "Volume habitable (m³)")?;
    if !main_room_size(
        area.unwrap_or(0) * 100,
        height.unwrap_or(0),
        volume.unwrap_or(0) * 10,
    ) {
        if area.is_some() && height.is_some() && volume.is_some() {
            entry.priority("Dimensions insuffisantes : ne pas remettre en location.");
        } else {
            entry.note("Vérifiez 9 m² avec 2,20 m de hauteur ou 20 m³.");
        }
    }
    let mut groups = vec![
        entry.group,
        diagnostics(facts, &lease)?,
        evidence(facts, kind)?,
        charges(facts, &lease)?,
        works(facts)?,
        departure(facts, kind, &lease)?,
    ];
    let mut proof = Section::new(facts, "Justificatifs");
    proof.input(
        "reference",
        "Référence du dossier conservé hors application",
        "text",
        &[],
    )?;
    groups.push(proof.group);
    Ok(ReviewPage {
        lease,
        groups,
        draft: Draft::default(),
        deposit_basis_changes: vec![],
    })
}

fn diagnostics(facts: &Facts, lease: &Contract) -> Result<Group> {
    let mut s = Section::new(facts, "Diagnostics à la signature ou au renouvellement");
    let renewal = s.day(
        "renewal",
        "Date de renouvellement ou reconduction (sinon signature)",
    )?;
    let event = renewal.or(lease.signed_on);
    let grade = s.select("grade", "Classe officielle au renouvellement", GRADES)?;
    let label = if renewal.is_some() {
        grade.chars().next()
    } else {
        lease.energy_class.as_deref().and_then(|v| v.chars().next())
    };
    let built = s
        .number("built", "Année de construction")?
        .map(i32::try_from)
        .transpose()
        .map_err(|_| AppError::Invalid("Année invalide."))?;
    if built.is_some_and(|y| !(1..=9999).contains(&y)) {
        return Err(AppError::Invalid("Année invalide."));
    }
    let mut checks = vec![
        ("dpe", "DPE", Some(Diagnostic::Energy)),
        ("lead", "Plomb", Some(Diagnostic::Lead { built })),
    ];
    for (name, label) in [("gas", "Gaz"), ("electric", "Électricité")] {
        let present = s.select(name, &format!("{label} · installation présente"), YES_NO)?;
        let installed = s.day(&format!("{name}_on"), &format!("{label} · installation"))?;
        checks.push((
            name,
            label,
            (present != "no").then_some(Diagnostic::GasOrElectricity { installed }),
        ));
    }
    for (name, label) in [("risks", "Risques"), ("noise", "Bruit aérien")] {
        let in_zone = match s.select(name, &format!("{label} · zone concernée"), YES_NO)? {
            "yes" => Some(true),
            "no" => Some(false),
            _ => None,
        };
        checks.push((name, label, Some(Diagnostic::RiskOrNoise { in_zone })));
    }
    if event.is_none() {
        s.note("Date de contrôle manquante. Complétez la signature ou le renouvellement.");
    }
    for (name, label_text, check) in checks {
        let issued = s.day(
            &format!("{name}_issued"),
            &format!("{label_text} · rapport remis, établi le"),
        )?;
        let valid = s.day(
            &format!("{name}_until"),
            &format!("{label_text} · valable jusqu’au"),
        )?;
        let report = issued.zip(valid).map(|(issued, valid_through)| Report {
            issued,
            valid_through,
        });
        let (Some(day), Some(check)) = (event, check) else {
            continue;
        };
        match check.annex(day, report.as_ref()) {
            Review::Required => s.note(format!(
                "{label_text} : rapport remis manquant ou invalide à cette date."
            )),
            Review::Unknown => s.note(format!("{label_text} : applicabilité à préciser.")),
            _ => {}
        }
        if name == "dpe" {
            if energy_class(day, label) == Review::Required {
                s.priority("DPE incompatible : ne pas louer ou renouveler sans réexamen.");
            }
            if report
                .as_ref()
                .is_none_or(|r| energy(day, r, label) == Review::Unknown)
            {
                s.note(
                    "Éligibilité énergétique à vérifier sans déduire une amélioration automatique.",
                );
            }
            if valid.is_some_and(|d| d < lease.today) {
                s.note("DPE expiré aujourd’hui. Vérifiez-le avant toute nouvelle location.");
            }
        }
    }
    Ok(s.group)
}

fn evidence_label(item: Evidence) -> &'static str {
    use Evidence::*;
    match item {
        Bedding => "Literie et couverture ou couette",
        BedroomShuttersOrCurtains => "Occultation des chambres",
        Hob => "Plaques de cuisson",
        OvenOrMicrowave => "Four ou micro-ondes",
        Refrigerator => "Réfrigérateur",
        FreezerOrCompartmentAtMostMinusSix => "Congélateur ou compartiment à −6 °C maximum",
        SufficientDishes => "Vaisselle suffisante",
        Utensils => "Ustensiles",
        Table => "Table",
        Seating => "Sièges",
        Shelves => "Rangements",
        Lighting => "Luminaires",
        CleaningEquipment => "Matériel de ménage adapté",
        Safety => "Sécurité et salubrité",
        Equipment => "Équipements en état",
        PestFree => "Absence de nuisibles",
        LocalDecency => "Règles locales de décence",
        SignedApplicableForm => "Modèle applicable signé",
        Parties => "Identité des parties",
        PremisesAndAmenities => "Description et équipements",
        EffectiveDateAndTerm => "Prise d’effet et durée",
        FinancialTerms => "Conditions financières",
        Communications => "Accès aux communications",
        InformationNotice => "Notice d’information",
        EntryInspectionAndKeys => "État des lieux et clés à l’entrée",
        Insurance => "Assurance du locataire",
        SignedEntryInventory => "Inventaire d’entrée signé",
        ExitInspectionAndKeys => "État des lieux et clés au départ",
        ExitInventory => "Inventaire de sortie",
        FiscalId => "Identifiant fiscal",
        PriorRent => "Loyer précédent",
        Works => "Travaux antérieurs",
        EnergyCosts => "Coûts énergétiques",
        RentControl => "Encadrement des loyers",
        Guarantor => "Caution ou Visale",
        WearGrid => "Grille de vétusté",
        CondominiumExtract => "Extrait de copropriété",
        LettingPermission => "Autorisation ou déclaration de location",
        AsbestosOnRequest => "Amiante disponible sur demande",
        NoticeInformation => "Notice du congé pour vente ou reprise",
        ForwardingAddress => "Adresse de départ",
        DeductionProof => "Justificatifs des retenues",
    }
}

fn checklist(s: &mut Section<'_>, stage: Stage, kind: Lease, extra: &[Evidence]) -> Result<()> {
    checklist_if(s, stage, kind, extra, true)
}

fn checklist_if(
    s: &mut Section<'_>,
    stage: Stage,
    kind: Lease,
    extra: &[Evidence],
    applicable: bool,
) -> Result<()> {
    for item in missing_evidence(stage, kind, Some(extra), &[]).unwrap_or_default() {
        let label = evidence_label(item);
        let value = s.select(&format!("proof_{item:?}"), label, YES_NO)?;
        if applicable
            && value != "yes"
            && (item != Evidence::DeductionProof
                || s.facts
                    .get("deductions")
                    .is_some_and(|v| cents(v).is_ok_and(|amount| amount > 0)))
        {
            s.group.pending += 1;
        }
    }
    Ok(())
}

fn evidence(facts: &Facts, kind: Lease) -> Result<Group> {
    use Evidence::*;
    let mut s = Section::new(facts, "Décence, contrat et pièces remises");
    checklist(&mut s, Stage::BeforeLetting, kind, &[])?;
    checklist(&mut s, Stage::Signing, kind, &[])?;
    for item in [
        FiscalId,
        PriorRent,
        Works,
        EnergyCosts,
        RentControl,
        Guarantor,
        WearGrid,
        CondominiumExtract,
        LettingPermission,
        AsbestosOnRequest,
    ] {
        let label = evidence_label(item);
        if !matches!(
            s.select(
                &format!("proof_{item:?}"),
                label,
                &[
                    ("yes", "Vérifié"),
                    ("no", "Manquant"),
                    ("na", "Non applicable après contrôle")
                ]
            )?,
            "yes" | "na"
        ) {
            s.group.pending += 1;
        }
    }
    Ok(s.group)
}

fn charges(facts: &Facts, lease: &Contract) -> Result<Group> {
    let mut s = Section::new(facts, "Charges et informations périodiques");
    let mode = lease.charge_type.as_str();
    let mode_label = match mode {
        "provisions" => "provisions",
        "flat" => "forfait",
        _ => "à vérifier",
    };
    s.note(format!(
        "Mode de charges {} au {} : {}.",
        if lease.start_on > lease.today {
            "prévu"
        } else {
            "applicable"
        },
        lease.terms_on.format("%d/%m/%Y"),
        mode_label
    ));
    let retained = ["paid", "actual", "statement"]
        .into_iter()
        .any(|key| facts.get(key).is_some_and(|value| !value.is_empty()));
    let ambiguous = lease.charge_period_ambiguous || (mode != "provisions" && retained);
    if lease.unknown_due_mode {
        s.note("Au moins une échéance conserve un mode de charges non renseigné. Vérifiez les conditions de cette période avant toute régularisation.");
    }
    if mode == "flat" {
        s.note("Forfait : aucune régularisation ultérieure pour les périodes au forfait.");
    } else if mode != "provisions" {
        s.note("Mode de charges à vérifier.");
    }
    if mode == "provisions" || ambiguous {
        let paid = s.amount("paid", "Provisions versées sur l’exercice (€)")?;
        let actual = s.amount("actual", "Part récupérable justifiée (€)")?;
        let sent = s.day("statement", "Décompte et répartition envoyés le")?;
        if lease.start_on > lease.today {
            s.note("Le bail n’a pas débuté. Aucun solde ni délai calculé avant l’entrée ; vérifiez les déclarations avant de les utiliser.");
        } else if ambiguous {
            // Neither the editable current contract nor merely knowing its
            // previous terms establishes an individually unknown due mode.
            // Migration 0006 deliberately leaves legacy snapshots unknown.
            s.note("Vérifiez quelles périodes relèvent des provisions et les déclarations conservées. Aucun solde ni délai calculé sans exercice identifié. Les périodes au forfait ne doivent pas être intégrées à une régularisation des provisions.");
        } else if let (Some(paid_cents), Some(cost), Some(day)) = (paid, actual, sent) {
            let statement = Charges::Provisions { paid_cents }
                .annual_statement(cost, day)
                .ok_or(AppError::Invalid("Date hors limites."))?;
            let balance = statement.balance_cents;
            s.note(format!(
                "{} : {}. Régularisation au plus tôt le {}. Justificatifs disponibles jusqu’au {}.",
                if balance < 0 {
                    "À rembourser"
                } else {
                    "Complément"
                },
                crate::receipt::money(balance.abs() as i64),
                statement.earliest_adjustment.format("%d/%m/%Y"),
                statement.evidence_until.format("%d/%m/%Y")
            ));
        } else {
            s.note(
                "Régularisation annuelle à préparer : justifiez les provisions et la répartition.",
            );
        }
    }
    let remote = s.select(
        "remote",
        "Individualisation télérelevable du chauffage, du froid ou de l’eau chaude",
        YES_NO,
    )?;
    let shared = s.select("water", "Contrat d’eau collectif", YES_NO)?;
    if remote.is_empty() || shared.is_empty() {
        s.note("Vérifiez les obligations d’information sur les consommations.");
    }
    for disclosure in disclosures(remote == "yes", shared == "yes") {
        s.note(match disclosure {
            Disclosure::MonthlyConsumption => "Transmettre les consommations chaque mois.",
            Disclosure::AnnualWaterBillAndQuality => {
                "Transmettre la facture et la qualité de l’eau chaque année."
            }
        });
    }
    Ok(s.group)
}

fn works(facts: &Facts) -> Result<Group> {
    let mut s = Section::new(facts, "Travaux, accès et tranquillité");
    let repair = match s.select(
        "repair",
        "Nature de la réparation",
        &[
            ("none", "Aucun travail concerné"),
            ("major", "Grosse réparation"),
            ("wear", "Vétusté"),
            ("force", "Force majeure"),
            ("tenant", "Entretien locatif"),
        ],
    )? {
        "major" => Some(Repair::Major),
        "wear" => Some(Repair::Wear),
        "force" => Some(Repair::ForceMajeure),
        "tenant" => Some(Repair::TenantMaintenance),
        _ => None,
    };
    if let Some(r) = repair {
        s.note(if r.landlord_responsible() {
            "Réparation à la charge du bailleur."
        } else {
            "Entretien locatif : vérifiez les exceptions."
        });
    }
    let days = s
        .number("days", "Durée des travaux concernés (jours)")?
        .unwrap_or(0);
    let notified = s.select("notified", "Information préalable du locataire", YES_NO)?;
    let access = s.select("access", "Accord pour entrer", YES_NO)?;
    let trouble = s.select("trouble", "Troubles de voisinage signalés", YES_NO)?;
    for action in actions(days, notified == "yes", access == "yes", trouble == "yes") {
        s.note(match action {
            Action::NotifyBeforeWorks => "Informer le locataire avant les travaux.",
            Action::ObtainAccessAgreement => "Ne pas entrer sans accord du locataire.",
            Action::ReviewRentReduction => {
                "Plus de 21 jours : vérifier la réduction proportionnelle du loyer."
            }
            Action::NotifyTenantOfDisturbance => {
                "Informer le locataire des troubles et conserver la preuve."
            }
        });
    }
    Ok(s.group)
}

// A deadline is based only on the authoritative, actual date kept on the lease.
// A legacy review date is evidence, not a second editable source.
fn current_key_date(
    facts: &Facts,
    keys: Option<NaiveDate>,
    today: NaiveDate,
) -> Result<Option<NaiveDate>> {
    let legacy = date(facts.get("keys").map_or("", String::as_str))?;
    Ok(keys.filter(|day| *day <= today && legacy.is_none_or(|old| old == *day)))
}

fn deposit_basis(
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

fn reported_deposit_balance(facts: &Facts) -> Result<Option<u64>> {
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

type RecordedRepayment = (String, String, String, String);

fn repayment_correction_needs_reason(previous: Option<&RecordedRepayment>, facts: &Facts) -> bool {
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

fn repayment_verified(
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

fn current_deposit_confirmation(facts: &Facts, keys: Option<NaiveDate>) -> bool {
    keys.is_some_and(|keys| {
        facts
            .get("deposit_keys")
            .is_some_and(|v| v == &keys.to_string())
    })
}

// Unknown facts are a request for verification, never evidence of a debt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DepositFollowUp {
    Verify { keys: NaiveDate, archive: bool },
    Repay { deadline: NaiveDate, balance: u64 },
}

fn deposit_follow_up(
    facts: &Facts,
    keys: Option<NaiveDate>,
    start: NaiveDate,
    today: NaiveDate,
    archive: bool,
) -> Option<DepositFollowUp> {
    let keys = keys.filter(|day| *day >= start && *day <= today)?;
    let verify = Some(DepositFollowUp::Verify { keys, archive });
    if !current_deposit_confirmation(facts, Some(keys)) {
        return verify;
    }
    let state = facts.get("deposit_state").map(String::as_str);
    // A known zero balance requires no deadline calculation, but it does
    // require verified facts and the same authoritative key date.
    if state == Some("none_due")
        && current_key_date(facts, Some(keys), today)
            .ok()
            .flatten()
            .is_some()
        && reported_deposit_balance(facts).ok().flatten() == Some(0)
    {
        return None;
    }
    // A malformed or incomplete historic declaration must not prevent
    // access to the rest of the global dashboard or assert a debt.
    let Some((deadline, balance)) = deposit_basis(facts, Some(keys), today).ok().flatten() else {
        return verify;
    };
    match state {
        Some("pending") if balance > 0 => Some(DepositFollowUp::Repay { deadline, balance }),
        Some("returned")
            if balance > 0
                && repayment_verified(facts, Some(keys), start, today, balance)
                    .unwrap_or(false) =>
        {
            None
        }
        _ => verify,
    }
}

#[derive(sqlx::FromRow)]
struct DepositCandidate {
    id: i64,
    label: String,
    tenant_name: String,
    keys_returned_on: Option<NaiveDate>,
    start_on: NaiveDate,
    today: NaiveDate,
    financial_tracking: bool,
    fact_keys: Vec<String>,
    fact_values: Vec<String>,
}

pub(super) struct DepositTask {
    pub id: i64,
    pub label: String,
    pub tenant_name: String,
    pub follow_up: DepositFollowUp,
}

pub(super) async fn deposit_tasks(pool: &PgPool) -> Result<Vec<DepositTask>> {
    let candidates: Vec<DepositCandidate> = sqlx::query_as(
        "SELECT l.id,p.label,l.tenant_name,l.keys_returned_on,l.start_on,current_date AS today,
         l.financial_tracking,
         ARRAY(SELECT key FROM jsonb_each_text(r.facts) ORDER BY key) fact_keys,
         ARRAY(SELECT value FROM jsonb_each_text(r.facts) ORDER BY key) fact_values
         FROM leases l JOIN properties p ON p.id=l.property_id
         LEFT JOIN LATERAL (SELECT facts FROM lease_reviews WHERE lease_id=l.id ORDER BY id DESC LIMIT 1) r ON true
         WHERE l.keys_returned_on IS NOT NULL AND l.kind IN ('empty','furnished')",
    )
    .fetch_all(pool)
    .await?;
    Ok(candidates
        .into_iter()
        .filter_map(DepositCandidate::into_task)
        .collect())
}

impl DepositCandidate {
    fn into_task(self) -> Option<DepositTask> {
        let facts: Facts = self.fact_keys.into_iter().zip(self.fact_values).collect();
        let follow_up = deposit_follow_up(
            &facts,
            self.keys_returned_on,
            self.start_on,
            self.today,
            !self.financial_tracking,
        )?;
        Some(DepositTask {
            id: self.id,
            label: self.label,
            tenant_name: self.tenant_name,
            follow_up,
        })
    }
}

fn departure(facts: &Facts, kind: Lease, lease: &Contract) -> Result<Group> {
    let mut s = Section::new(facts, "Congé, départ et restitution du dépôt");
    let notice = s.select("notice", "Congé du bailleur pour vente ou reprise", YES_NO)?;
    let leaving = s.select("leaving", "Départ en cours ou réalisé", YES_NO)?;
    let legacy = date(facts.get("keys").map_or("", String::as_str))?;
    if let Some(keys) = lease.keys_returned_on {
        s.note(format!("Remise des clés enregistrée dans le bail : {}. Modifiez le bail pour corriger cette date.", keys.format("%d/%m/%Y")));
    }
    if let Some(old) = legacy.filter(|old| Some(*old) != lease.keys_returned_on) {
        s.priority(format!("Ancienne date de remise dans un contrôle : {}. Rapprochez-la de la date effective du bail ; aucun délai calculé tant que les dates ne concordent pas.", old.format("%d/%m/%Y")));
        if lease.keys_returned_on.is_some() {
            s.select(
                "keys_resolution",
                "Rapprocher l’ancienne date",
                &[("use_lease", "Après vérification, conserver la date du bail")],
            )?;
        }
    }
    s.select("same", "États des lieux conformes", YES_NO)?;
    s.amount("received", "Dépôt réellement reçu (€)")?;
    let deductions = s.amount("deductions", "Retenues (€), zéro si aucune")?;
    let state = s.select(
        "deposit_state",
        "Restitution du solde du dépôt",
        &[
            ("pending", "Solde intégral restant dû, vérifié"),
            ("returned", "Solde intégral restitué, vérifié"),
            ("none_due", "Aucun solde à restituer, vérifié"),
        ],
    )?;
    s.day(
        "deposit_returned_on",
        "Date réelle de restitution intégrale",
    )?;
    s.amount("deposit_returned_amount", "Montant réellement restitué (€)")?;
    s.input(
        "deposit_reference",
        "Référence ou justificatif de la restitution",
        "text",
        &[],
    )?;
    let correction = s.input(
        "deposit_correction_reason",
        "Motif si vous corrigez une restitution déjà enregistrée",
        "text",
        &[],
    )?;
    if !correction.is_empty() {
        s.note(format!(
            "Motif de la dernière correction : {correction}. Le contrôle précédent reste conservé."
        ));
    }
    // A new correction must carry its own reason, not silently replay an old one.
    if let Some(field) = s.group.fields.last_mut() {
        field.value.clear();
    }
    checklist_if(
        &mut s,
        Stage::LandlordSaleOrOccupationNotice,
        kind,
        &[],
        notice == "yes",
    )?;
    let departing = leaving == "yes"
        || lease.keys_returned_on.is_some()
        || legacy.is_some()
        || deductions.is_some();
    checklist_if(
        &mut s,
        Stage::Departure,
        kind,
        &[Evidence::DeductionProof],
        departing,
    )?;
    let follow_up = deposit_follow_up(
        facts,
        lease.keys_returned_on,
        lease.start_on,
        lease.today,
        false,
    );
    if departing {
        let basis = deposit_basis(facts, lease.keys_returned_on, lease.today)?;
        if state == "none_due" && lease.keys_returned_on.is_some() && follow_up.is_none() {
            s.note("Aucun solde à restituer, confirmé.");
        } else if let Some((deadline, balance)) = basis {
            s.note(format!(
                "Solde calculé d’après les déclarations : {}.",
                crate::receipt::money(balance as i64)
            ));
            if balance == 0 {
                s.note("Aucun solde à restituer d’après ces déclarations ; confirmez le statut après vérification.");
            } else if current_deposit_confirmation(facts, lease.keys_returned_on)
                && state == "returned"
                && repayment_verified(
                    facts,
                    lease.keys_returned_on,
                    lease.start_on,
                    lease.today,
                    balance,
                )?
            {
                s.note(format!(
                    "Restitution intégrale déclarée effectuée le {} : {} · Justificatif : {}. Aucun rappel de remboursement.",
                    date(facts.get("deposit_returned_on").map_or("", String::as_str))?.map(|day| day.format("%d/%m/%Y").to_string()).unwrap_or_default(),
                    crate::receipt::money(balance as i64),
                    facts.get("deposit_reference").map_or("", String::as_str),
                ));
            } else if current_deposit_confirmation(facts, lease.keys_returned_on)
                && state == "pending"
            {
                s.priority(format!(
                    "Solde déclaré restant dû. Date limite ordinaire : {}. {}",
                    deadline.format("%d/%m/%Y"),
                    if lease.today > deadline {
                        "Délai écoulé."
                    } else {
                        ""
                    }
                ));
                s.group.reopened = true;
            } else {
                s.note("Confirmez un solde effectivement restant dû ou une restitution réellement effectuée pour activer le suivi.");
            }
        } else {
            if let Some(balance) = reported_deposit_balance(facts)? {
                s.note(format!(
                    "Solde du dépôt déclaré : {}.",
                    crate::receipt::money(balance as i64)
                ));
            }
            s.note("Solde ou délai à vérifier : date effective dans le bail, comparaison des états des lieux, montant reçu, retenues et justificatifs.");
        }
    }
    if matches!(follow_up, Some(DepositFollowUp::Verify { .. })) {
        s.note("Vérifiez la situation du dépôt et confirmez son statut. Aucun montant ni délai ne sont présumés.");
        s.group.reopened = true;
    }
    // A changed core date invalidates previous confirmation; require the operator
    // to choose again instead of silently resubmitting an old outstanding status.
    if !state.is_empty() && !current_deposit_confirmation(facts, lease.keys_returned_on) {
        for field in &mut s.group.fields {
            if field.name == "deposit_state" {
                field.value.clear();
            }
        }
        s.note("Le suivi doit être confirmé à nouveau après modification de la date de remise des clés.");
    }
    Ok(s.group)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example_contract(kind: &str) -> Contract {
        Contract {
            id: 1,
            property_id: 2,
            tenant_name: "Locataire fictif".into(),
            property_label: "Bien fictif".into(),
            property_ownership: "personal".into(),
            kind: kind.into(),
            charge_type: "provisions".into(),
            terms_on: date("2026-12-31").unwrap().unwrap(),
            charge_period_ambiguous: false,
            unknown_due_mode: false,
            charge_context: "1:-:provisions".into(),
            rent_cents: Some(90000),
            deposit_cents: Some(90000),
            deposit_basis_rent_cents: Some(90000),
            deposit_basis_kind: Some(kind.into()),
            deposit_basis_advance_months: Some(1),
            deposit_basis_provisional: false,
            qualifying_share: false,
            advance_months: Some(1),
            signed_on: date("2026-10-01").unwrap(),
            energy_class: Some("D".into()),
            revision: 1,
            today: date("2026-12-31").unwrap().unwrap(),
            keys_returned_on: date("2026-11-30").unwrap(),
            start_on: date("2025-01-01").unwrap().unwrap(),
        }
    }

    #[test]
    fn inapplicable_review_answers_are_not_retained_as_current_evidence() {
        let mut facts = Facts::from_iter(
            [
                ("gas", "no"),
                ("gas_on", "2005-01-01"),
                ("gas_issued", "2024-01-01"),
                ("risks", "no"),
                ("risks_until", "2027-01-01"),
                ("electric", ""),
                ("electric_on", "2001-01-01"),
                ("built", "1949"),
                ("lead_issued", "2024-01-01"),
                ("renewal", ""),
                ("grade", "D"),
                ("proof_NoticeInformation", "yes"),
                ("reference", "Dossier fictif"),
            ]
            .map(|(key, value)| (key.to_owned(), value.to_owned())),
        );
        normalize_conditions(&mut facts, false);
        for name in [
            "gas_on",
            "gas_issued",
            "risks_until",
            "lead_issued",
            "grade",
            "proof_NoticeInformation",
        ] {
            assert!(!facts.contains_key(name), "{name}");
        }
        assert_eq!(facts["electric_on"], "2001-01-01");
        assert_eq!(facts["reference"], "Dossier fictif");
    }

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
    fn manual_regime_review_preserves_deposit_declarations_without_ordinary_calculation() {
        let mut lease = example_contract("other");
        lease.deposit_cents = Some(180_000);
        let facts = Facts::from([
            ("received".into(), "900".into()),
            ("deposit_state".into(), "returned".into()),
            ("deposit_returned_amount".into(), "900".into()),
            ("deposit_returned_on".into(), "2026-12-10".into()),
            ("deposit_reference".into(), "Fictional <transfer>".into()),
        ]);
        let html = build(lease, &facts).unwrap().render().unwrap();
        for expected in [
            "Vérification manuelle nécessaire",
            "Dépôt contractuel déclaré : 1800,00 €",
            "Montant reçu déclaré précédemment : 900,00 €",
            "Le dépôt contractuel et le montant réellement reçu déclaré diffèrent",
            "Montant de restitution déclaré précédemment : 900,00 €",
            "Date de restitution déclarée précédemment : 10/12/2026",
            "Fictional ",
        ] {
            assert!(html.contains(expected), "{expected}");
        }
        for absent in [
            "Dépôt excessif",
            "Date limite ordinaire",
            "Fictional <transfer>",
        ] {
            assert!(!html.contains(absent), "{absent}");
        }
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
    fn deposit_review_does_not_infer_a_cap_from_current_rent() {
        let mut lease = example_contract("empty");
        lease.rent_cents = Some(85_000);
        let html = build(lease, &Facts::new()).unwrap().render().unwrap();
        assert!(html.contains("Loyer hors charges d’origine déclaré pour le dépôt : 900,00 €"));
        assert!(!html.contains("Dépôt excessif"));
        let mut lease = example_contract("furnished");
        lease.rent_cents = Some(110_000);
        lease.deposit_basis_kind = Some("empty".into());
        lease.deposit_cents = Some(90_001);
        let html = build(lease, &Facts::new()).unwrap().render().unwrap();
        assert!(html.contains("Dépôt excessif"));
        let mut lease = example_contract("empty");
        lease.deposit_basis_rent_cents = None;
        lease.deposit_basis_kind = None;
        lease.deposit_basis_advance_months = None;
        lease.rent_cents = Some(85_000);
        let html = build(lease, &Facts::new()).unwrap().render().unwrap();
        assert!(html.contains("Conditions d’origine du dépôt ou montant à vérifier"));
        assert!(!html.contains("Dépôt excessif"));
    }

    #[test]
    fn historical_lessor_declaration_is_independent_of_current_property_ownership() {
        for (ownership, display) in [("personal", "En propre"), ("sci", "SCI")] {
            for (declaration, months) in [("", None), ("family", Some(36)), ("company", Some(72))] {
                let mut lease = example_contract("empty");
                lease.property_ownership = ownership.into();
                let facts = if declaration.is_empty() {
                    Facts::new()
                } else {
                    Facts::from([("lessor".into(), declaration.into())])
                };
                let review = build(lease, &facts).unwrap();
                let contract = &review.groups[0];
                assert_eq!(
                    contract
                        .fields
                        .iter()
                        .find(|field| field.name == "lessor")
                        .unwrap()
                        .value,
                    declaration
                );
                match months {
                    None => {
                        assert!(
                            contract
                                .notes
                                .iter()
                                .any(|note| note.contains("Précisez le type de bailleur"))
                        );
                        assert!(
                            !contract
                                .notes
                                .iter()
                                .any(|note| note.contains("Durée minimale ordinaire"))
                        );
                    }
                    Some(months) => assert!(contract.notes.iter().any(|note| {
                        note.contains(&format!("Durée minimale ordinaire : {months} mois"))
                    })),
                }
                let html = review.render().unwrap();
                assert!(html.contains(&format!(
                    "<dt>Détention actuelle du bien</dt><dd>{display}</dd>"
                )));
                assert!(html.contains("La détention actuelle du bien ne permet pas de déduire le régime à la signature."));
            }
        }
    }

    #[test]
    fn advisory_review_uses_explicit_facts_and_escapes_the_reference() {
        let data = Facts::from_iter(
            [
                ("reference", "<fiction>"),
                ("area", "9"),
                ("height", "220"),
                ("lessor", "family"),
                ("term", "12"),
                ("built", "1949"),
                ("dpe_issued", "2026-01-01"),
                ("dpe_until", "2027-01-01"),
                ("gas", "no"),
                ("electric", "yes"),
                ("electric_on", "2026-01-01"),
                ("risks", "no"),
                ("noise", "no"),
                ("paid", "500"),
                ("actual", "500.01"),
                ("statement", "2028-01-31"),
                ("water", "yes"),
                ("remote", "yes"),
                ("days", "22"),
                ("repair", "major"),
                ("trouble", "yes"),
                ("notice", "yes"),
                ("keys", "2026-11-30"),
                ("same", "no"),
                ("received", "900"),
                ("deductions", "10"),
                ("proof_DeductionProof", "yes"),
            ]
            .map(|(key, value)| (key.to_string(), value.to_string())),
        );
        let html = build(example_contract("empty"), &data)
            .unwrap()
            .render()
            .unwrap();
        for message in [
            "Durée courte",
            "Complément : 0,01 €",
            "29/02/2028",
            "Ne pas entrer",
            "Plus de 21 jours",
            "des troubles",
            "890,00 €",
            "Notice du congé",
        ] {
            assert!(html.contains(message), "{message}");
        }
        for absent in [
            "<fiction>",
            "Dimensions insuffisantes",
            "rapport remis manquant",
            "Inventaire d’entrée signé",
            "Éligibilité énergétique à vérifier",
        ] {
            assert!(!html.contains(absent), "{absent}");
        }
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

    fn pending_deposit_facts() -> Facts {
        Facts::from_iter(
            [
                ("same", "yes"),
                ("received", "100"),
                ("deductions", "0"),
                ("deposit_state", "pending"),
                ("deposit_keys", "2026-11-30"),
            ]
            .map(|(key, value)| (key.into(), value.into())),
        )
    }

    #[test]
    fn deposit_follow_up_distinguishes_verified_debt_from_verification() {
        let candidate = |facts: Facts, keys: Option<NaiveDate>, archive: bool| {
            let (fact_keys, fact_values) = facts.into_iter().unzip();
            DepositCandidate {
                id: 21,
                label: "Bien fictif".into(),
                tenant_name: "Locataire fictif".into(),
                keys_returned_on: keys,
                start_on: date("2025-01-01").unwrap().unwrap(),
                today: date("2026-12-31").unwrap().unwrap(),
                financial_tracking: !archive,
                fact_keys,
                fact_values,
            }
            .into_task()
        };
        let keys = date("2026-11-30").unwrap();
        let original = pending_deposit_facts();
        let task = candidate(original.clone(), keys, false).unwrap();
        assert_eq!(task.id, 21);
        assert_eq!(
            task.follow_up,
            DepositFollowUp::Repay {
                deadline: date("2026-12-30").unwrap().unwrap(),
                balance: 10000,
            }
        );
        assert!(candidate(original.clone(), None, false).is_none());
        assert!(candidate(original.clone(), date("2027-01-01").unwrap(), false).is_none());
        let verify = |keys: Option<NaiveDate>| DepositFollowUp::Verify {
            keys: keys.unwrap(),
            archive: false,
        };
        let changed = date("2026-11-29").unwrap();
        assert_eq!(
            candidate(original.clone(), changed, false)
                .unwrap()
                .follow_up,
            verify(changed)
        );
        assert_eq!(
            candidate(Facts::new(), keys, false).unwrap().follow_up,
            verify(keys)
        );
        assert_eq!(
            candidate(Facts::new(), keys, true).unwrap().follow_up,
            DepositFollowUp::Verify {
                keys: keys.unwrap(),
                archive: true,
            }
        );
        for (field, value) in [
            ("deposit_state", "returned"),
            ("deposit_state", ""),
            ("deposit_keys", ""),
            ("keys", "2026-11-29"),
            ("same", ""),
            ("received", ""),
            ("received", "invalid"),
            ("received", "0"),
            ("deductions", ""),
            ("deductions", "10"),
        ] {
            let mut altered = original.clone();
            altered.insert(field.into(), value.into());
            assert_eq!(
                candidate(altered, keys, false).unwrap().follow_up,
                verify(keys),
                "{field}={value}"
            );
        }
        let mut returned = original.clone();
        returned.insert("deposit_state".into(), "returned".into());
        returned.insert("deposit_returned_on".into(), "2026-12-10".into());
        returned.insert("deposit_returned_amount".into(), "100".into());
        returned.insert("deposit_reference".into(), "Virement fictif".into());
        assert!(candidate(returned.clone(), keys, false).is_none());
        assert_eq!(
            candidate(returned, changed, false).unwrap().follow_up,
            verify(changed)
        );
        let mut zero = original;
        zero.remove("same");
        zero.insert("received".into(), "0".into());
        zero.insert("deposit_state".into(), "none_due".into());
        assert!(candidate(zero.clone(), keys, false).is_none());
        assert!(candidate(zero.clone(), keys, true).is_none());
        assert_eq!(
            candidate(zero, changed, false).unwrap().follow_up,
            verify(changed)
        );
    }

    #[test]
    fn review_surfaces_only_verified_deadlines_and_repayment_evidence() {
        let mut facts = pending_deposit_facts();
        let rendered = |facts: &Facts, keys| {
            let mut lease = example_contract("empty");
            lease.keys_returned_on = keys;
            build(lease, facts).unwrap().render().unwrap()
        };
        let keys = date("2026-11-30").unwrap();
        let html = rendered(&facts, keys);
        assert!(html.contains("Solde déclaré restant dû"));
        assert!(html.contains("30/12/2026"));
        assert!(html.contains("Délai écoulé."));
        facts.insert("same".into(), "no".into());
        let html = rendered(&facts, keys);
        assert!(html.contains("30/01/2027"));
        assert!(!html.contains("Délai écoulé."));
        facts.insert("keys".into(), "2026-11-29".into());
        let html = rendered(&facts, keys);
        assert!(html.contains("Ancienne date de remise dans un contrôle"));
        assert!(html.contains("name=\"keys_resolution\""));
        assert!(!html.contains("30/01/2027"));
        facts.remove("keys");
        let html = rendered(&facts, date("2026-11-29").unwrap());
        assert!(html.contains("doit être confirmé à nouveau"));
        assert!(!html.contains("Solde déclaré restant dû"));
        facts.insert("deposit_state".into(), "returned".into());
        facts.insert("deposit_returned_on".into(), "2026-12-10".into());
        facts.insert("deposit_returned_amount".into(), "100".into());
        facts.insert("deposit_reference".into(), "<virement fictif>".into());
        facts.insert(
            "deposit_correction_reason".into(),
            "Correction vérifiée".into(),
        );
        let html = rendered(&facts, keys);
        assert!(html.contains("Restitution intégrale déclarée effectuée le 10/12/2026"));
        assert!(html.contains("Correction vérifiée"));
        assert!(!html.contains("<virement fictif>"));
        assert!(!html.contains("Solde déclaré restant dû"));
        facts.insert("received".into(), "0".into());
        let html = rendered(&facts, keys);
        assert!(html.contains("Aucun solde à restituer"));
        assert!(!html.contains("Solde déclaré restant dû"));
    }

    #[test]
    fn a_previous_full_repayment_requires_a_new_reason_if_evidence_changes() {
        let previous = (
            "returned".into(),
            "2026-12-10".into(),
            "100".into(),
            "Référence".into(),
        );
        let mut facts = Facts::from_iter(
            [
                ("deposit_state", "returned"),
                ("deposit_returned_on", "2026-12-10"),
                ("deposit_returned_amount", "100"),
                ("deposit_reference", "Référence"),
            ]
            .map(|(key, value)| (key.into(), value.into())),
        );
        assert!(!repayment_correction_needs_reason(None, &facts));
        assert!(!repayment_correction_needs_reason(Some(&previous), &facts));
        facts.insert("deposit_returned_amount".into(), "90".into());
        assert!(repayment_correction_needs_reason(Some(&previous), &facts));
        facts.insert("deposit_state".into(), "pending".into());
        assert!(repayment_correction_needs_reason(Some(&previous), &facts));
        facts.insert("deposit_correction_reason".into(), " ".into());
        assert!(repayment_correction_needs_reason(Some(&previous), &facts));
        facts.insert(
            "deposit_correction_reason".into(),
            "Correction vérifiée".into(),
        );
        assert!(!repayment_correction_needs_reason(Some(&previous), &facts));
        normalize_conditions(&mut facts, true);
        assert!(!facts.contains_key("deposit_returned_on"));
        assert!(!facts.contains_key("deposit_reference"));
        assert!(!facts.contains_key("deposit_returned_amount"));
    }

    #[test]
    fn charge_review_preserves_declarations_without_inventing_a_mixed_period_balance() {
        let facts = Facts::from_iter(
            [
                ("paid", "100"),
                ("actual", "99.99"),
                ("statement", "2026-01-31"),
            ]
            .map(|(k, v)| (k.into(), v.into())),
        );
        let mut lease = example_contract("furnished");
        let ordinary = charges(&facts, &lease).unwrap();
        assert!(
            ordinary
                .notes
                .iter()
                .any(|note| note.contains("À rembourser : 0,01 €"))
        );
        for mode in ["flat", "provisions"] {
            lease.charge_type = mode.into();
            lease.charge_period_ambiguous = true;
            let group = charges(&facts, &lease).unwrap();
            assert!(
                group
                    .notes
                    .iter()
                    .any(|note| note.contains("Aucun solde ni délai calculé"))
            );
            assert!(
                !group
                    .notes
                    .iter()
                    .any(|note| note.contains("À rembourser") || note.contains("Complément"))
            );
            for (key, value) in &facts {
                assert!(
                    group
                        .fields
                        .iter()
                        .any(|field| field.name == *key && field.value == *value)
                );
            }
        }
        lease.charge_period_ambiguous = false;
        lease.charge_type = "provisions".into();
        lease.start_on = lease.today.succ_opt().unwrap();
        let planned = charges(&facts, &lease).unwrap();
        assert!(
            planned
                .notes
                .iter()
                .any(|note| note.contains("Le bail n’a pas débuté"))
        );
        assert!(
            !planned
                .notes
                .iter()
                .any(|note| note.contains("À rembourser") || note.contains("Complément"))
        );
        lease.start_on = lease.today;
        lease.charge_type = "flat".into();
        assert!(
            charges(&facts, &lease)
                .unwrap()
                .fields
                .iter()
                .any(|field| field.name == "paid")
        );
        assert!(
            !charges(&Facts::new(), &lease)
                .unwrap()
                .fields
                .iter()
                .any(|field| field.name == "paid")
        );
    }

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

    #[test]
    fn incomplete_or_exceptional_contracts_never_report_eligibility() {
        let empty = Facts::new();
        let mut lease = example_contract("furnished");
        lease.advance_months = None;
        lease.signed_on = None;
        lease.energy_class = None;
        lease.charge_type = "flat".into();
        let html = build(lease, &empty).unwrap().render().unwrap();
        for message in [
            "Inventaire d’entrée signé",
            "Périodicité",
            "Date de contrôle manquante",
            "aucune régularisation",
            "Literie",
        ] {
            assert!(html.contains(message));
        }
        let other = build(example_contract("other"), &empty)
            .unwrap()
            .render()
            .unwrap();
        assert!(other.contains("Vérification manuelle"));
        assert!(!other.contains("Enregistrer le contrôle"));
        for (key, value) in [
            ("keys", "2026-02-31"),
            ("area", "-1"),
            ("gas", "fake"),
            ("days", "-1"),
            ("built", "10000"),
        ] {
            let facts = Facts::from([(key.into(), value.into())]);
            assert!(build(example_contract("empty"), &facts).is_err());
        }
    }
}
