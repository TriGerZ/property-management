-- New documents retain the recipient recorded at issue time. Do not invent
-- metadata for old PDF archives: those rows keep a NULL snapshot.
ALTER TABLE receipts ADD tenant_name_at_issue text;
ALTER TABLE payment_receipts ADD tenant_name_at_issue text;

CREATE OR REPLACE VIEW rent_ledger AS
SELECT d.id,l.property_id,p.label,coalesce(r.tenant_name_at_issue,l.tenant_name) AS tenant_name,
    d.period_start,d.period_end,d.due_on,d.rent_cents+d.charges_cents AS expected,
    coalesce(a.paid,0)::bigint AS paid,a.last_payment,r.due_id IS NOT NULL AS issued
FROM rent_dues d JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id
LEFT JOIN receipts r ON r.due_id=d.id
LEFT JOIN LATERAL (
    SELECT sum(amount_cents) AS paid,max(received_on) AS last_payment FROM payments WHERE due_id=d.id
) a ON true;

CREATE OR REPLACE VIEW payment_receipt_ledger AS
WITH credits AS (
    SELECT p.*,sum(amount_cents) OVER (
        PARTITION BY due_id ORDER BY received_on,id ROWS UNBOUNDED PRECEDING
    )::bigint AS paid_to_date FROM payments p
)
SELECT c.id AS payment_id,c.due_id,c.external_reference,c.received_on,
    c.amount_cents,c.paid_to_date,d.expected,d.property_id,d.label,
    coalesce(pr.tenant_name_at_issue,d.tenant_name) AS tenant_name,d.period_start,d.period_end,
    c.paid_to_date < d.expected AS receipt_eligible,
    pr.payment_id IS NOT NULL AS receipt_issued,d.issued AS final_receipt_issued,pr.issued_on
FROM credits c JOIN rent_ledger d ON d.id=c.due_id
LEFT JOIN payment_receipts pr ON pr.payment_id=c.id;
