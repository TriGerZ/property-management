//! Server-side lease checks and operator reviews. No automatic ledger changes.
use super::forms::Draft;
use super::{AppError, Form, Html, Path, PgPool, Redirect, Result, State, Template, cents};

mod contract;
mod deposit;
mod follow_up;
mod presentation;
#[cfg(test)]
mod test_support;

pub(super) use contract::Terms;
pub(super) use deposit::{DepositBasis, DepositCorrection, SigningRent, validate_deposit_change};
pub(super) use follow_up::{DepositFollowUp, DepositTask, deposit_tasks};

use contract::{Facts, contract, regime};
use deposit::{
    RecordedRepayment, current_key_date, deposit_basis, repayment_correction_needs_reason,
    repayment_verified, reported_deposit_balance,
};
use presentation::build;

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
