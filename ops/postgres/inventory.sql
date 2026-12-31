SET TIME ZONE 'UTC';
-- The restore command inventories the database before applying migrations.
SELECT EXISTS(SELECT FROM _sqlx_migrations WHERE version=7 AND success) AS has_changes \gset
WITH table_contents(name, rows) AS (
    SELECT 'landlord', jsonb_agg(to_jsonb(t) ORDER BY singleton) FROM landlord t
    UNION ALL SELECT 'properties', jsonb_agg(to_jsonb(t) ORDER BY id) FROM properties t
    UNION ALL SELECT 'leases', jsonb_agg(to_jsonb(t) ORDER BY id) FROM leases t
    UNION ALL SELECT 'rent_dues', jsonb_agg(to_jsonb(t) ORDER BY id) FROM rent_dues t
    UNION ALL SELECT 'payments', jsonb_agg(to_jsonb(t) ORDER BY id) FROM payments t
\if :has_changes
    UNION ALL SELECT 'payment_changes', jsonb_agg(to_jsonb(t) ORDER BY id) FROM payment_changes t
\endif
    UNION ALL SELECT 'receipts', jsonb_agg(to_jsonb(t) ORDER BY due_id) FROM receipts t
    UNION ALL SELECT 'payment_receipts', jsonb_agg(to_jsonb(t) ORDER BY payment_id) FROM payment_receipts t
    UNION ALL SELECT '_sqlx_migrations', jsonb_agg(to_jsonb(t) ORDER BY version) FROM _sqlx_migrations t
)
SELECT name, jsonb_array_length(coalesce(rows, '[]'::jsonb)),
    encode(sha256(convert_to(coalesce(rows, '[]'::jsonb)::text, 'UTF8')), 'hex')
FROM table_contents ORDER BY name;
SELECT sequencename, last_value FROM pg_sequences
WHERE schemaname = 'public' ORDER BY sequencename;
-- Older archives can be inventoried before applying the review migration.
SELECT to_regclass('public.lease_reviews') IS NOT NULL AS has_reviews \gset
\if :has_reviews
WITH reviews(name, rows) AS (
    SELECT 'lease_reviews', jsonb_agg(to_jsonb(t) ORDER BY id) FROM lease_reviews t
    UNION ALL SELECT 'receipt_requests', jsonb_agg(to_jsonb(t) ORDER BY due_id) FROM receipt_requests t
)
SELECT name, jsonb_array_length(coalesce(rows, '[]'::jsonb)),
    encode(sha256(convert_to(coalesce(rows, '[]'::jsonb)::text, 'UTF8')), 'hex')
FROM reviews ORDER BY name;
\endif

-- Delivery tracking was introduced separately; old archives have no partial delivery table.
SELECT to_regclass('public.payment_receipt_deliveries') IS NOT NULL AS has_deliveries \gset
\if :has_deliveries
WITH tracking AS (SELECT jsonb_agg(to_jsonb(t) ORDER BY payment_id) AS rows FROM payment_receipt_deliveries t)
SELECT 'payment_receipt_deliveries', jsonb_array_length(coalesce(rows, '[]'::jsonb)),
    encode(sha256(convert_to(coalesce(rows, '[]'::jsonb)::text, 'UTF8')), 'hex') FROM tracking;
\endif

-- Term snapshots are independent of current contract figures.
SELECT to_regclass('public.lease_term_history') IS NOT NULL AS has_terms \gset
\if :has_terms
WITH history AS (SELECT jsonb_agg(to_jsonb(t) ORDER BY lease_id,valid_until) AS rows FROM lease_term_history t)
SELECT 'lease_term_history', jsonb_array_length(coalesce(rows, '[]'::jsonb)),
    encode(sha256(convert_to(coalesce(rows, '[]'::jsonb)::text, 'UTF8')), 'hex') FROM history;
\endif
