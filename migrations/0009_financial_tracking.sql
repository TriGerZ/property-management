-- Existing leases retain their original financial coverage. No dues, payments
-- or archived documents are rewritten or inferred from incomplete history.
ALTER TABLE leases
    ADD financial_tracking boolean NOT NULL DEFAULT true,
    ADD tracking_start_on date,
    ADD CHECK (financial_tracking OR (tracking_start_on IS NULL AND end_on IS NOT NULL));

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
SELECT m.id AS lease_id,m.property_id,m.tenant_name,m.rent_cents,m.charges_cents,
    lower(gap) AS period_start,upper(gap)-1 AS period_end,
    least(last_day,first_day+(due_day-1)) AS due_on,
    gap <> daterange(first_day,last_day,'[]') AS partial
FROM months m CROSS JOIN LATERAL unnest(
    datemultirange(daterange(greatest(first_day,first_tracked_day),least(last_day,end_on),'[]'))
    - coalesce((SELECT range_agg(daterange(d.period_start,d.period_end,'[]')) FROM rent_dues d
        WHERE d.lease_id=m.id AND d.cancelled_at IS NULL
          AND d.period_start<=last_day AND d.period_end>=first_day),'{}'::datemultirange)
) gap;
