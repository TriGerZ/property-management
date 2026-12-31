-- Keep legacy contracts and due snapshots untouched.
ALTER TABLE leases
    ADD qualifying_share boolean NOT NULL DEFAULT false,
    ADD advance_months smallint CHECK (advance_months BETWEEN 1 AND 3),
    ADD signed_on date,
    ADD energy_class text CHECK (energy_class ~ '^[A-G]$');

-- Save successive operator reviews, including the inputs behind earlier decisions.
CREATE TABLE lease_reviews (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    lease_id bigint NOT NULL REFERENCES leases(id),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    facts jsonb NOT NULL CHECK (jsonb_typeof(facts) = 'object')
);
CREATE INDEX ON lease_reviews(lease_id, id DESC);

CREATE TABLE receipt_requests (
    due_id bigint PRIMARY KEY REFERENCES rent_dues(id),
    requested_on date NOT NULL,
    email_agreed boolean NOT NULL,
    delivered_on date,
    channel text CHECK (channel IN ('paper', 'email')),
    CHECK ((delivered_on IS NULL) = (channel IS NULL)),
    CHECK (delivered_on >= requested_on),
    CHECK (channel <> 'email' OR email_agreed)
);
