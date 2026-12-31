-- Record facts independently from the verified last day owed. A protected
-- period stays in the ledger, but cannot be used to claim an obsolete amount.
ALTER TABLE leases ADD departure_on date, ADD keys_returned_on date,
    ADD CHECK (departure_on IS NULL OR (end_on IS NOT NULL AND departure_on BETWEEN start_on AND end_on)),
    ADD CHECK (keys_returned_on IS NULL OR (end_on IS NOT NULL AND keys_returned_on BETWEEN start_on AND end_on));
ALTER TABLE rent_dues ADD reconciliation_required boolean NOT NULL DEFAULT false,
    ADD reconciliation_resolved_on date, ADD reconciliation_note text,
    ADD CHECK ((reconciliation_resolved_on IS NULL AND reconciliation_note IS NULL)
        OR (reconciliation_required AND reconciliation_resolved_on IS NOT NULL
            AND reconciliation_note IS NOT NULL AND trim(reconciliation_note)<>''
            AND length(reconciliation_note)<=200));

CREATE OR REPLACE VIEW rent_ledger AS
SELECT d.id,l.property_id,p.label,coalesce(r.tenant_name_at_issue,d.tenant_name) AS tenant_name,
    d.period_start,d.period_end,d.due_on,d.rent_cents+d.charges_cents AS expected,
    coalesce(a.paid,0)::bigint AS paid,a.last_payment,r.due_id IS NOT NULL AS issued,
    d.charge_type IS NOT NULL AS charge_type_known, d.reconciliation_required,
    d.reconciliation_resolved_on,d.reconciliation_note
FROM rent_dues d JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id
LEFT JOIN receipts r ON r.due_id=d.id
LEFT JOIN (
    SELECT due_id,sum(amount_cents) AS paid,max(received_on) AS last_payment
    FROM allocated_payments GROUP BY due_id
) a ON a.due_id=d.id WHERE d.cancelled_at IS NULL;

CREATE OR REPLACE VIEW payment_receipt_ledger AS
WITH credits AS (
    SELECT p.*,sum(amount_cents) OVER (
        PARTITION BY due_id ORDER BY received_on,id ROWS UNBOUNDED PRECEDING
    )::bigint AS paid_to_date FROM allocated_payments p
)
SELECT c.id AS payment_id,c.due_id,c.external_reference,c.received_on,
    c.amount_cents,c.paid_to_date,d.expected,d.property_id,d.label,
    coalesce(pr.tenant_name_at_issue,d.tenant_name) AS tenant_name,d.period_start,d.period_end,
    c.paid_to_date < d.expected AND NOT d.reconciliation_required AS receipt_eligible,
    pr.payment_id IS NOT NULL AS receipt_issued,d.issued AS final_receipt_issued,pr.issued_on,c.revision,d.reconciliation_required
FROM credits c JOIN rent_ledger d ON d.id=c.due_id
LEFT JOIN payment_receipts pr ON pr.payment_id=c.id;
