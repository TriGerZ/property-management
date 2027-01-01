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
