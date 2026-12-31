-- A cancelled period stays available for audit. Only active periods reserve dates.
ALTER TABLE rent_dues DROP CONSTRAINT rent_dues_lease_id_period_start_key,
    ADD cancelled_at timestamptz,
    ADD tenant_name text, ADD tenant_address text, ADD rental_address text,
    ADD owner_name text, ADD owner_address text, ADD ownership text,
    ADD identity_confirmed boolean NOT NULL DEFAULT false;
CREATE UNIQUE INDEX active_due_start ON rent_dues(lease_id,period_start) WHERE cancelled_at IS NULL;

CREATE VIEW lease_parties AS
SELECT l.id AS lease_id,l.tenant_name,coalesce(nullif(trim(l.tenant_postal_address),''),p.address) AS tenant_address,
    p.address AS rental_address,p.ownership,
    CASE WHEN p.ownership='sci' AND p.use_profile THEN '' WHEN p.use_profile THEN o.name ELSE p.landlord_name END AS owner_name,
    CASE WHEN p.ownership='sci' AND p.use_profile THEN '' WHEN p.use_profile THEN o.address ELSE p.landlord_address END AS owner_address
FROM leases l JOIN properties p ON p.id=l.property_id LEFT JOIN landlord o ON true;

-- Historical values cannot be inferred. Keep a draft for explicit review before issue.
UPDATE rent_dues d SET tenant_name=coalesce(
    (SELECT tenant_name_at_issue FROM receipts WHERE due_id=d.id),
    (SELECT pr.tenant_name_at_issue FROM payments c JOIN payment_receipts pr ON pr.payment_id=c.id
     WHERE c.due_id=d.id AND pr.tenant_name_at_issue IS NOT NULL ORDER BY c.id LIMIT 1),p.tenant_name),
    tenant_address=p.tenant_address,rental_address=p.rental_address,ownership=p.ownership,
    owner_name=p.owner_name,owner_address=p.owner_address
FROM lease_parties p WHERE d.lease_id=p.lease_id;

ALTER TABLE rent_dues ALTER COLUMN tenant_name SET NOT NULL,
    ALTER COLUMN tenant_address SET NOT NULL, ALTER COLUMN rental_address SET NOT NULL,
    ALTER COLUMN ownership SET NOT NULL, ADD CHECK(ownership IN ('personal','sci'));

CREATE FUNCTION snapshot_due_parties() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    SELECT tenant_name,tenant_address,rental_address,ownership,owner_name,owner_address,
           coalesce(owner_name,'')<>'' AND coalesce(owner_address,'')<>''
    INTO NEW.tenant_name,NEW.tenant_address,NEW.rental_address,NEW.ownership,NEW.owner_name,
         NEW.owner_address,NEW.identity_confirmed
    FROM lease_parties WHERE lease_id=NEW.lease_id;
    RETURN NEW;
END $$;
CREATE TRIGGER snapshot_due BEFORE INSERT ON rent_dues FOR EACH ROW EXECUTE FUNCTION snapshot_due_parties();

-- Subtract all covered days, including legacy dues crossing calendar boundaries.
CREATE OR REPLACE VIEW pending_periods AS
WITH months AS (
    SELECT l.*,m::date AS first_day,(m + interval '1 month - 1 day')::date AS last_day
    FROM leases l CROSS JOIN LATERAL generate_series(date_trunc('month',start_on::timestamp),
        least(end_on,current_date)::timestamp,interval '1 month') m
    WHERE due_day IS NOT NULL AND start_on <= current_date
)
SELECT m.id AS lease_id,m.property_id,m.tenant_name,m.rent_cents,m.charges_cents,
    lower(gap) AS period_start,upper(gap)-1 AS period_end,
    least(last_day,first_day+(due_day-1)) AS due_on,
    gap <> daterange(first_day,last_day,'[]') AS partial
FROM months m CROSS JOIN LATERAL unnest(
    datemultirange(daterange(greatest(first_day,start_on),least(last_day,end_on),'[]'))
    - coalesce((SELECT range_agg(daterange(d.period_start,d.period_end,'[]')) FROM rent_dues d
        WHERE d.lease_id=m.id AND d.cancelled_at IS NULL
          AND d.period_start<=last_day AND d.period_end>=first_day),'{}'::datemultirange)
) gap;

-- Bank entries and their unique references never change. The latest revision
-- supplies the allocation, including zero for a reversal or full refund.
CREATE TABLE payment_changes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    payment_id bigint NOT NULL REFERENCES payments(id),
    from_due bigint NOT NULL REFERENCES rent_dues(id),
    due_id bigint NOT NULL REFERENCES rent_dues(id),
    amount_cents bigint NOT NULL CHECK(amount_cents>=0),
    received_on date NOT NULL,
    kind text NOT NULL CHECK(kind IN ('reverse','correct','transfer','refund')),
    reason text NOT NULL CHECK(trim(reason)<>''),
    recorded_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX payment_changes_latest ON payment_changes(payment_id,id DESC);
CREATE VIEW allocated_payments AS
SELECT p.id,coalesce(c.due_id,p.due_id) AS due_id,p.external_reference,
       coalesce(c.received_on,p.received_on) AS received_on,coalesce(c.amount_cents,p.amount_cents) AS amount_cents,
       coalesce(c.id,0) AS revision
FROM payments p LEFT JOIN LATERAL (
    SELECT * FROM payment_changes WHERE payment_id=p.id ORDER BY id DESC LIMIT 1
) c ON true WHERE coalesce(c.amount_cents,p.amount_cents)>0;

ALTER TABLE payment_receipts ADD paid_at_issue bigint CHECK(paid_at_issue>0);
CREATE OR REPLACE VIEW rent_ledger AS
SELECT d.id,l.property_id,p.label,coalesce(r.tenant_name_at_issue,d.tenant_name) AS tenant_name,
    d.period_start,d.period_end,d.due_on,d.rent_cents+d.charges_cents AS expected,
    coalesce(a.paid,0)::bigint AS paid,a.last_payment,r.due_id IS NOT NULL AS issued,
    d.charge_type IS NOT NULL AS charge_type_known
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
    c.paid_to_date < d.expected AS receipt_eligible,
    pr.payment_id IS NOT NULL AS receipt_issued,d.issued AS final_receipt_issued,pr.issued_on,c.revision
FROM credits c JOIN rent_ledger d ON d.id=c.due_id
LEFT JOIN payment_receipts pr ON pr.payment_id=c.id;
