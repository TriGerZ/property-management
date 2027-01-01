-- Releasing an allocation is not a reversal or an outgoing bank movement.
-- Preserve the original entry and all revisions; a real positive credit may
-- return to the unmatched list and later be matched again.
ALTER TABLE payment_changes DROP CONSTRAINT payment_changes_kind_check;
-- Identify the unnamed shape constraint introduced by migration 15 by its
-- column set, rather than assuming a generated constraint suffix.
DO $$
DECLARE shape_name text;
BEGIN
    SELECT conname INTO STRICT shape_name FROM pg_constraint
    WHERE conrelid='payment_changes'::regclass AND contype='c'
        AND conkey @> ARRAY(
            SELECT attnum FROM pg_attribute WHERE attrelid='payment_changes'::regclass
                AND attname IN ('kind','from_due','due_id')
        );
    EXECUTE format('ALTER TABLE payment_changes DROP CONSTRAINT %I', shape_name);
END $$;
ALTER TABLE payment_changes
    ADD CONSTRAINT payment_changes_kind_check CHECK (kind IN ('reverse','correct','transfer','refund','allocate','unmatch')),
    ADD CONSTRAINT payment_changes_allocation_shape CHECK (
        (kind='allocate' AND from_due IS NULL AND due_id IS NOT NULL AND amount_cents>0)
        OR (kind='unmatch' AND from_due IS NOT NULL AND due_id IS NULL AND amount_cents>0)
        OR (kind IN ('correct','reverse') AND from_due IS NULL AND due_id IS NULL)
        OR (kind NOT IN ('allocate','unmatch') AND from_due IS NOT NULL AND due_id IS NOT NULL)
    );
DROP INDEX one_initial_match_per_credit;
CREATE INDEX payment_changes_matches ON payment_changes(payment_id,id) WHERE kind='allocate';

-- The independently verified receiving owner is the FIRST match, not a
-- mutable projection of the current allocation. Direct-entry credits have
-- no such evidence until explicitly verified against a receiving account.
CREATE OR REPLACE VIEW bank_credit_states AS
SELECT p.id,p.external_reference,p.received_on AS original_date,p.amount_cents AS original_amount,
       p.bank_source AS original_source,p.bank_ownership AS original_ownership,
       p.bank_owner_name AS original_owner_name,p.bank_owner_address AS original_owner_address,
       s.due_id,s.received_on,s.amount_cents,s.revision,coalesce(latest.kind,'') AS last_kind,
       a.bank_ownership AS verified_ownership,a.bank_owner_name AS verified_owner_name,
       a.bank_owner_address AS verified_owner_address,
       CASE WHEN e.id IS NULL THEN p.bank_source ELSE e.bank_source END AS bank_source,
       CASE WHEN e.id IS NULL THEN p.bank_ownership ELSE e.bank_ownership END AS bank_ownership,
       CASE WHEN e.id IS NULL THEN p.bank_owner_name ELSE e.bank_owner_name END AS bank_owner_name,
       CASE WHEN e.id IS NULL THEN p.bank_owner_address ELSE e.bank_owner_address END AS bank_owner_address
FROM payments p JOIN payment_state s ON s.id=p.id
LEFT JOIN payment_changes latest ON latest.id=s.revision
LEFT JOIN LATERAL (
    SELECT * FROM payment_changes WHERE payment_id=p.id AND kind='allocate' ORDER BY id LIMIT 1
) a ON true
LEFT JOIN LATERAL (
    SELECT * FROM payment_changes WHERE payment_id=p.id AND kind='correct' AND from_due IS NULL
    ORDER BY id DESC LIMIT 1
) e ON true
WHERE p.due_id IS NULL OR EXISTS(
    SELECT FROM payment_changes WHERE payment_id=p.id AND kind='unmatch'
);
