-- A partial payment receipt archives the exact bytes for one real payment.
CREATE TABLE payment_receipts (
    payment_id bigint PRIMARY KEY REFERENCES payments(id),
    issued_on date NOT NULL,
    pdf bytea NOT NULL CHECK (octet_length(pdf) > 0)
);

-- Order by bank receipt date, then by the stable payment id for same-day credits.
-- This is the known balance immediately after that specific credit, not today's balance.
CREATE VIEW payment_receipt_ledger AS
WITH credits AS (
    SELECT p.*, sum(amount_cents) OVER (
        PARTITION BY due_id ORDER BY received_on, id ROWS UNBOUNDED PRECEDING
    )::bigint AS paid_to_date
    FROM payments p
)
SELECT c.id AS payment_id, c.due_id, c.external_reference, c.received_on,
    c.amount_cents, c.paid_to_date, d.expected, d.property_id, d.label,
    d.tenant_name, d.period_start, d.period_end,
    c.paid_to_date < d.expected AS receipt_eligible,
    pr.payment_id IS NOT NULL AS receipt_issued,
    d.issued AS final_receipt_issued,
    pr.issued_on
FROM credits c JOIN rent_ledger d ON d.id=c.due_id
LEFT JOIN payment_receipts pr ON pr.payment_id=c.id;
