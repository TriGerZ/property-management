//! Receipt issuance owns the transaction from the first ledger read through archival.
use super::{
    DueId, LedgerError, PaymentId, Result,
    postgres::{
        PartialCredit, ReceiptData, allocated_due_for_payment, archive_full, archive_partial,
        business_date, lock_due, partial_credit, receipt_data, verify_issuance_version,
    },
};
use crate::receipt;
use chrono::NaiveDate;
use property_management::rent::RentDue;
use sqlx::PgPool;

pub(crate) async fn issue_full(
    pool: &PgPool,
    due_id: DueId,
    observed_version: Option<&str>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    if !lock_due(&mut tx, due_id).await? {
        verify_issuance_version(&mut tx, due_id, observed_version).await?;
        let d = receipt_data(&mut tx, due_id).await?;
        let last_payment = d.full_payment_date()?;
        let now = business_date(&mut tx).await?;
        let pdf = d.pdf(last_payment, now, None)?;
        archive_full(&mut tx, due_id, now, pdf, &d.tenant_name).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn issue_partial(
    pool: &PgPool,
    payment_id: PaymentId,
    observed_version: Option<&str>,
) -> Result<DueId> {
    let mut tx = pool.begin().await?;
    let due_id = allocated_due_for_payment(&mut tx, payment_id).await?;
    // Serialize with both payment entry and final rent receipt issuance.
    let final_issued = lock_due(&mut tx, due_id).await?;
    let p = partial_credit(&mut tx, payment_id, due_id).await?;
    if !p.receipt_issued {
        verify_issuance_version(&mut tx, due_id, observed_version).await?;
        p.validate_new_receipt(final_issued)?;
        let d = receipt_data(&mut tx, due_id).await?;
        let today = business_date(&mut tx).await?;
        let pdf = d.pdf(
            p.received_on,
            today,
            Some(receipt::PartialSettlement {
                payment_cents: p.amount_cents,
                paid_to_date_cents: p.paid_to_date,
            }),
        )?;
        archive_partial(
            &mut tx,
            payment_id,
            today,
            pdf,
            &d.tenant_name,
            p.paid_to_date,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(due_id)
}

impl ReceiptData {
    fn full_payment_date(&self) -> Result<NaiveDate> {
        if !(RentDue {
            rent_cents: self.rent_cents as u64,
            charges_cents: self.charges_cents as u64,
        })
        .receipt_eligible(self.paid_cents as u64)
        .map_err(|_| LedgerError::InvalidDue)?
        {
            return Err(LedgerError::NotFullySettled);
        }
        self.last_payment.ok_or(LedgerError::MissingPaymentDate)
    }

    fn pdf(
        &self,
        paid_on: NaiveDate,
        issue_date: NaiveDate,
        partial: Option<receipt::PartialSettlement>,
    ) -> Result<Vec<u8>> {
        let doc = receipt::Receipt {
            landlord: &self.landlord_name,
            landlord_address: &self.landlord_address,
            tenant: &self.tenant_name,
            tenant_postal_address: &self.tenant_postal_address,
            address: &self.address,
            period_start: &self.period_start.format("%d/%m/%Y").to_string(),
            period_end: &self.period_end.format("%d/%m/%Y").to_string(),
            paid_on: &paid_on.format("%d/%m/%Y").to_string(),
            issued_on: &issue_date.format("%d/%m/%Y").to_string(),
            issued_at: &self.receipt_city,
            charge_type: &self.charge_type,
            rent_cents: self.rent_cents,
            charges_cents: self.charges_cents,
            demo: self.demo,
        };
        match partial {
            Some(partial) => receipt::generate_partial(&doc, partial),
            None => receipt::generate(&doc),
        }
        .inspect_err(|_| tracing::warn!(failure = "pdf", "PDF rendering failed"))
        .map_err(LedgerError::PdfRendering)
    }
}

impl PartialCredit {
    fn validate_new_receipt(&self, final_issued: bool) -> Result<()> {
        if final_issued || !self.receipt_eligible {
            return Err(LedgerError::PartialReceiptUnavailable);
        }
        if self.receipt_refund_prefix {
            return Err(LedgerError::ManualPartialReceiptRequired);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
