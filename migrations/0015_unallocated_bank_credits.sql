-- One original payment row and unique reference for every entered bank credit,
-- whether initially matched to rent or awaiting review. Existing allocations
-- retain their original due; their bank account provenance remains unknown.
ALTER TABLE payments ALTER COLUMN due_id DROP NOT NULL,
    ADD bank_source text,
    ADD bank_ownership text,
    ADD bank_owner_name text,
    ADD bank_owner_address text,
    ADD CHECK (due_id IS NOT NULL OR (bank_source IS NOT NULL AND trim(bank_source)<>''
        AND length(bank_source)<=200)),
    ADD CHECK ((bank_ownership IS NULL AND bank_owner_name IS NULL AND bank_owner_address IS NULL)
        OR (bank_ownership IS NOT NULL AND bank_ownership IN ('personal','sci')
            AND bank_owner_name IS NOT NULL AND trim(bank_owner_name)<>''
            AND bank_owner_address IS NOT NULL AND trim(bank_owner_address)<>'' AND
            length(bank_owner_name)<=200 AND length(bank_owner_address)<=200));

-- An initial match is a revision, not a second credit. Corrections of an
-- unmatched entry also append revisions. A null due explicitly means no
-- allocation; it must never be treated as a fallback to an old allocation.
ALTER TABLE payment_changes DROP CONSTRAINT payment_changes_kind_check,
    ALTER COLUMN from_due DROP NOT NULL,
    ALTER COLUMN due_id DROP NOT NULL,
    ADD bank_source text,
    ADD bank_ownership text,
    ADD bank_owner_name text,
    ADD bank_owner_address text,
    ADD CHECK (kind IN ('reverse','correct','transfer','refund','allocate')),
    ADD CHECK ((kind='allocate' AND from_due IS NULL AND due_id IS NOT NULL AND amount_cents>0)
        OR (kind IN ('correct','reverse') AND from_due IS NULL AND due_id IS NULL)
        OR (kind<>'allocate' AND from_due IS NOT NULL AND due_id IS NOT NULL)),
    ADD CHECK ((bank_ownership IS NULL AND bank_owner_name IS NULL AND bank_owner_address IS NULL)
        OR (bank_ownership IS NOT NULL AND bank_ownership IN ('personal','sci')
            AND bank_owner_name IS NOT NULL AND trim(bank_owner_name)<>''
            AND bank_owner_address IS NOT NULL AND trim(bank_owner_address)<>'' AND
            length(bank_owner_name)<=200 AND length(bank_owner_address)<=200)),
    ADD CHECK (kind<>'allocate' OR bank_ownership IS NOT NULL),
    ADD CHECK (kind<>'correct' OR from_due IS NOT NULL OR
        (bank_source IS NOT NULL AND trim(bank_source)<>'' AND length(bank_source)<=200));
CREATE UNIQUE INDEX one_initial_match_per_credit ON payment_changes(payment_id) WHERE kind='allocate';

CREATE VIEW payment_state AS
SELECT p.id,CASE WHEN c.id IS NULL THEN p.due_id ELSE c.due_id END AS due_id,
       p.external_reference,coalesce(c.received_on,p.received_on) AS received_on,
       coalesce(c.amount_cents,p.amount_cents) AS amount_cents,coalesce(c.id,0) AS revision
FROM payments p LEFT JOIN LATERAL (
    SELECT * FROM payment_changes WHERE payment_id=p.id ORDER BY id DESC LIMIT 1
) c ON true;

CREATE OR REPLACE VIEW allocated_payments AS
SELECT id,due_id,external_reference,received_on,amount_cents,revision FROM payment_state
WHERE due_id IS NOT NULL AND amount_cents>0;

-- This is an allocation state, NOT a cash-year total. Preserve original
-- receipt dates/amounts plus correction/refund revisions for future accounting.
CREATE VIEW bank_credit_states AS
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
LEFT JOIN payment_changes a ON a.payment_id=p.id AND a.kind='allocate'
LEFT JOIN LATERAL (
    SELECT * FROM payment_changes WHERE payment_id=p.id AND kind='correct' AND from_due IS NULL
    ORDER BY id DESC LIMIT 1
) e ON true
WHERE p.due_id IS NULL;
