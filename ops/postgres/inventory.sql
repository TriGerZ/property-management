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
