-- Snapshot the charge mode when each due is created, alongside its amounts.
-- Existing dues may predate a lease edit; their actual mode cannot be inferred
-- reliably. Keep NULL and use the truthful generic PDF label "Charges".
-- Archived PDF bytes are never changed by this migration.
ALTER TABLE rent_dues ADD charge_type text CHECK (charge_type IN ('provisions','flat'));

CREATE OR REPLACE VIEW rent_ledger AS
SELECT d.id,l.property_id,p.label,coalesce(r.tenant_name_at_issue,l.tenant_name) AS tenant_name,
    d.period_start,d.period_end,d.due_on,d.rent_cents+d.charges_cents AS expected,
    coalesce(a.paid,0)::bigint AS paid,a.last_payment,r.due_id IS NOT NULL AS issued,
    d.charge_type IS NOT NULL AS charge_type_known
FROM rent_dues d JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id
LEFT JOIN receipts r ON r.due_id=d.id
LEFT JOIN LATERAL (
    SELECT sum(amount_cents) AS paid,max(received_on) AS last_payment FROM payments WHERE due_id=d.id
) a ON true;
