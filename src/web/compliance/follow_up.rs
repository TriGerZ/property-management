//! Portfolio-wide follow-up tasks derived from explicit review evidence.
use super::super::{PgPool, Result};
use super::contract::Facts;
use super::deposit::{
    current_deposit_confirmation, current_key_date, deposit_basis, repayment_verified,
    reported_deposit_balance,
};
use chrono::NaiveDate;

// Unknown facts are a request for verification, never evidence of a debt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::web) enum DepositFollowUp {
    Verify { keys: NaiveDate, archive: bool },
    Repay { deadline: NaiveDate, balance: u64 },
}

pub(super) fn deposit_follow_up(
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

pub(in crate::web) struct DepositTask {
    pub id: i64,
    pub label: String,
    pub tenant_name: String,
    pub follow_up: DepositFollowUp,
}

pub(in crate::web) async fn deposit_tasks(pool: &PgPool) -> Result<Vec<DepositTask>> {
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

#[cfg(test)]
mod tests {
    use super::super::contract::date;
    use super::super::test_support::pending_deposit_facts;
    use super::*;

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
}
