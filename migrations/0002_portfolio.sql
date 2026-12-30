CREATE TABLE landlord (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    name text NOT NULL, address text NOT NULL, email text NOT NULL, phone text NOT NULL
);
ALTER TABLE properties
    ADD kind text NOT NULL DEFAULT '',
    ADD surface numeric(9,2) CHECK (surface > 0),
    ADD rooms integer CHECK (rooms > 0),
    ADD use_profile boolean NOT NULL DEFAULT false;
ALTER TABLE leases
    ADD kind text CHECK (kind IN ('empty','furnished','other')),
    ADD charge_type text CHECK (charge_type IN ('provisions','flat')),
    ADD due_day integer CHECK (due_day BETWEEN 1 AND 31),
    ADD deposit_cents bigint CHECK (deposit_cents >= 0),
    ALTER bank_reference SET DEFAULT gen_random_uuid()::text;

-- Existing periods, including manually entered periods spanning months, take precedence.
CREATE VIEW pending_periods AS
WITH months AS (
    SELECT l.*, m::date AS first_day, (m + interval '1 month - 1 day')::date AS last_day
    FROM leases l CROSS JOIN LATERAL generate_series(
        date_trunc('month', start_on::timestamp),
        least(end_on,current_date)::timestamp, interval '1 month') m
    WHERE due_day IS NOT NULL AND start_on <= current_date
)
SELECT id AS lease_id, property_id, tenant_name, rent_cents, charges_cents,
    greatest(first_day,start_on) AS period_start, least(last_day,end_on) AS period_end,
    least(last_day,first_day + (due_day-1)) AS due_on,
    (first_day < start_on OR coalesce(last_day > end_on,false)) AS partial
FROM months m
WHERE NOT EXISTS (SELECT FROM rent_dues d WHERE d.lease_id=m.id
    AND d.period_start <= last_day AND d.period_end >= first_day);

CREATE VIEW rent_ledger AS
SELECT d.id,l.property_id,p.label,l.tenant_name,d.period_start,d.period_end,d.due_on,
    d.rent_cents+d.charges_cents AS expected,
    coalesce(a.paid,0)::bigint AS paid, a.last_payment,
    r.due_id IS NOT NULL AS issued
FROM rent_dues d JOIN leases l ON l.id=d.lease_id JOIN properties p ON p.id=l.property_id
LEFT JOIN receipts r ON r.due_id=d.id
LEFT JOIN LATERAL (
    SELECT sum(amount_cents) AS paid,max(received_on) AS last_payment FROM payments WHERE due_id=d.id
) a ON true;
