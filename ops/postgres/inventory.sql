\set ON_ERROR_STOP on
SET TIME ZONE 'UTC';
SET bytea_output = 'hex';
SET search_path = pg_catalog, public;
-- The restore command inventories the database before applying migrations.
-- Accept only contiguous, successful migration ledgers. A future migration
-- adding a public table must explicitly extend the inventory contract.
SELECT coalesce(count(*) > 0 AND bool_and(success) AND min(version)=1
        AND count(*)=max(version), false) AS supported,
    coalesce(max(version)>=2, false) AS has_landlord,
    coalesce(max(version)>=4, false) AS has_payment_receipts,
    coalesce(max(version)>=7, false) AS has_changes,
    coalesce(max(version)>=8, false) AS has_reviews,
    coalesce(max(version)>=11, false) AS has_deliveries,
    coalesce(max(version)>=13, false) AS has_terms,
    coalesce(max(version)>=14, false) AS has_due_snapshot_changes,
    coalesce(max(version)>=16, false) AS has_document_reviews,
    coalesce(max(version)>=18, false) AS has_receipt_request_changes,
    coalesce(max(version)>=19, false) AS has_deposit_basis_changes,
    coalesce(max(version),0) AS schema_version
FROM _sqlx_migrations \gset
\if :supported
\else
DO $$ BEGIN RAISE EXCEPTION 'Unsupported or incomplete migration ledger; inventory is not verified'; END $$;
\endif
-- Do not infer the schema from the tables that happen to exist. Every expected
-- table must be present, and no new public table may be silently omitted.
WITH expected(name, introduced_in) AS (
    VALUES ('_sqlx_migrations',1),('properties',1),('leases',1),('rent_dues',1),
        ('payments',1),('receipts',1),('landlord',2),('payment_receipts',4),
        ('payment_changes',7),('lease_reviews',8),('receipt_requests',8),
        ('payment_receipt_deliveries',11),('lease_term_history',13),('due_snapshot_changes',14),
        ('document_review_events',16),('document_rectification_pdfs',16),
        ('receipt_request_changes',18),('lease_deposit_basis_changes',19)
), actual(name) AS (
    SELECT tablename::text FROM pg_tables WHERE schemaname='public'
)
SELECT NOT EXISTS (
    SELECT FROM (SELECT name FROM expected WHERE introduced_in<=:schema_version) e
    FULL JOIN actual a USING(name) WHERE e.name IS NULL OR a.name IS NULL
) AS schema_matches \gset
\if :schema_matches
\else
DO $$ BEGIN RAISE EXCEPTION 'Public tables do not match the recorded migration version; inventory is not verified'; END $$;
\endif
-- Version 2 hashes the complete canonical JSON of each row individually, then
-- hashes their ordered, fixed-length (32-byte) digests. Never aggregate the
-- JSON text/bytea payloads themselves: JSONB arrays are limited to 256 MiB.
-- Counts, order, and all columns (including archived PDF bytes) remain covered.
SELECT 'inventory_format', 2;
WITH table_contents(name, row_count, row_digests) AS (
    SELECT 'properties', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM properties t
\if :has_landlord
    UNION ALL SELECT 'landlord', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY singleton) FROM landlord t
\endif
    -- Migration 19 adds original deposit basis columns; the complete row hash preserves them.
    UNION ALL SELECT 'leases', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM leases t
    UNION ALL SELECT 'rent_dues', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM rent_dues t
    -- Migration 15 adds unmatched credit fields to payments and payment_changes;
    -- both complete row hashes already include all new and historical values.
    -- Migration 17 adds allocation-release revisions to payment_changes;
    -- the same complete row hashes also preserve repeated match evidence.
    UNION ALL SELECT 'payments', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM payments t
\if :has_changes
    UNION ALL SELECT 'payment_changes', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM payment_changes t
\endif
    UNION ALL SELECT 'receipts', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY due_id) FROM receipts t
\if :has_payment_receipts
    UNION ALL SELECT 'payment_receipts', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY payment_id) FROM payment_receipts t
\endif
\if :has_terms
    UNION ALL SELECT 'lease_term_history', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY lease_id,valid_until) FROM lease_term_history t
\endif
\if :has_due_snapshot_changes
    UNION ALL SELECT 'due_snapshot_changes', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM due_snapshot_changes t
\endif
\if :has_document_reviews
    UNION ALL SELECT 'document_review_events', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM document_review_events t
    UNION ALL SELECT 'document_rectification_pdfs', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY review_event_id) FROM document_rectification_pdfs t
\endif
\if :has_receipt_request_changes
    UNION ALL SELECT 'receipt_request_changes', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM receipt_request_changes t
\endif
\if :has_deposit_basis_changes
    UNION ALL SELECT 'lease_deposit_basis_changes', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM lease_deposit_basis_changes t
\endif
\if :has_reviews
    UNION ALL SELECT 'lease_reviews', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY id) FROM lease_reviews t
    UNION ALL SELECT 'receipt_requests', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY due_id) FROM receipt_requests t
\endif
\if :has_deliveries
    UNION ALL SELECT 'payment_receipt_deliveries', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY payment_id) FROM payment_receipt_deliveries t
\endif
    UNION ALL SELECT '_sqlx_migrations', count(*),
        string_agg(sha256(convert_to(to_jsonb(t)::text, 'UTF8')), ''::bytea ORDER BY version) FROM _sqlx_migrations t
)
SELECT name, row_count, encode(sha256(coalesce(row_digests, ''::bytea)), 'hex')
FROM table_contents ORDER BY name COLLATE "C";
SELECT sequencename, last_value FROM pg_sequences
WHERE schemaname = 'public' ORDER BY sequencename::text COLLATE "C";
