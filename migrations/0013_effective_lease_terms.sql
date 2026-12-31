-- Preserve prior schedule terms without rewriting existing dues or PDF snapshots.
ALTER TABLE leases ALTER COLUMN rent_cents DROP NOT NULL,
    ALTER COLUMN charges_cents DROP NOT NULL,
    ADD CHECK (NOT financial_tracking OR
        (rent_cents IS NOT NULL AND charges_cents IS NOT NULL));
-- Unknown amounts on completed archive-only contracts remain NULL, not zero.
CREATE TABLE lease_term_history (
    lease_id bigint NOT NULL REFERENCES leases(id),
    valid_until date NOT NULL,
    rent_cents bigint NOT NULL CHECK (rent_cents>=0),
    charges_cents bigint NOT NULL CHECK (charges_cents>=0),
    charge_type text CHECK (charge_type IN ('provisions','flat')),
    due_day integer CHECK (due_day BETWEEN 1 AND 31),
    PRIMARY KEY (lease_id,valid_until)
);

CREATE OR REPLACE VIEW pending_periods AS
WITH tracked AS (
    SELECT l.*,greatest(start_on,coalesce(tracking_start_on,start_on)) AS first_tracked_day
    FROM leases l WHERE financial_tracking AND due_day IS NOT NULL
), months AS (
    SELECT l.*,m::date AS first_day,(m + interval '1 month - 1 day')::date AS last_day
    FROM tracked l CROSS JOIN LATERAL generate_series(date_trunc('month',first_tracked_day::timestamp),
        least(end_on,current_date)::timestamp,interval '1 month') m
    WHERE first_tracked_day <= least(end_on,current_date)
)
SELECT m.id AS lease_id,m.property_id,m.tenant_name,
    coalesce(h.rent_cents,m.rent_cents) AS rent_cents,
    coalesce(h.charges_cents,m.charges_cents) AS charges_cents,
    lower(gap) AS period_start,upper(gap)-1 AS period_end,
    least(last_day,first_day+(coalesce(h.due_day,m.due_day)-1)) AS due_on,
    gap <> daterange(first_day,last_day,'[]') AS partial,
    CASE WHEN h.lease_id IS NOT NULL THEN h.charge_type ELSE m.charge_type END AS scheduled_charge_type
FROM months m LEFT JOIN LATERAL (
    SELECT * FROM lease_term_history WHERE lease_id=m.id AND valid_until>first_day
    ORDER BY valid_until LIMIT 1
) h ON true CROSS JOIN LATERAL unnest(
    datemultirange(daterange(greatest(first_day,first_tracked_day),least(last_day,end_on),'[]'))
    - coalesce((SELECT range_agg(daterange(d.period_start,d.period_end,'[]')) FROM rent_dues d
        WHERE d.lease_id=m.id AND d.cancelled_at IS NULL
          AND d.period_start<=last_day AND d.period_end>=first_day),'{}'::datemultirange)
) gap;

-- Historical owner/contact details are only a proposal, not confirmed facts.
CREATE OR REPLACE FUNCTION snapshot_due_parties() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    SELECT tenant_name,tenant_address,rental_address,ownership,owner_name,owner_address,
           coalesce(owner_name,'')<>'' AND coalesce(owner_address,'')<>''
           AND NEW.period_start>=current_date
    INTO NEW.tenant_name,NEW.tenant_address,NEW.rental_address,NEW.ownership,NEW.owner_name,
         NEW.owner_address,NEW.identity_confirmed
    FROM lease_parties WHERE lease_id=NEW.lease_id;
    RETURN NEW;
END $$;
