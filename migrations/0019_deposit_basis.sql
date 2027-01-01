-- Existing lease schedules are not proof of the contractual rent at the
-- constitution of a deposit. Preserve unknown evidence without backfilling.
ALTER TABLE leases
    ADD COLUMN deposit_basis_rent_cents bigint CHECK (deposit_basis_rent_cents >= 0),
    ADD COLUMN deposit_basis_kind text CHECK (deposit_basis_kind IN ('empty','furnished','other')),
    ADD COLUMN deposit_basis_advance_months smallint CHECK (deposit_basis_advance_months BETWEEN 1 AND 3),
    ADD COLUMN deposit_basis_provisional boolean NOT NULL DEFAULT false,
    ADD CHECK (NOT deposit_basis_provisional OR deposit_basis_rent_cents IS NOT NULL),
    ADD CHECK ((deposit_basis_rent_cents IS NULL AND deposit_basis_kind IS NULL AND deposit_basis_advance_months IS NULL)
        OR (deposit_basis_rent_cents IS NOT NULL AND deposit_basis_kind IS NOT NULL));

-- Correct factual errors without overwriting the earlier declarations.
CREATE TABLE lease_deposit_basis_changes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    lease_id bigint NOT NULL REFERENCES leases(id),
    old_rent_cents bigint CHECK (old_rent_cents >= 0),
    old_kind text CHECK (old_kind IN ('empty','furnished','other')),
    old_advance_months smallint CHECK (old_advance_months BETWEEN 1 AND 3),
    old_deposit_cents bigint CHECK (old_deposit_cents >= 0),
    old_provisional boolean NOT NULL,
    new_rent_cents bigint NOT NULL CHECK (new_rent_cents >= 0),
    new_kind text NOT NULL CHECK (new_kind IN ('empty','furnished','other')),
    new_advance_months smallint CHECK (new_advance_months BETWEEN 1 AND 3),
    new_deposit_cents bigint CHECK (new_deposit_cents >= 0),
    reason text NOT NULL CHECK (length(trim(reason)) BETWEEN 1 AND 200),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((old_rent_cents,old_kind,old_advance_months,old_deposit_cents)
        IS DISTINCT FROM (new_rent_cents,new_kind,new_advance_months,new_deposit_cents))
);
CREATE INDEX lease_deposit_basis_changes_lease ON lease_deposit_basis_changes(lease_id,id DESC);
