CREATE TABLE properties (
  id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  label text NOT NULL CHECK (length(trim(label)) > 0),
  address text NOT NULL CHECK (length(trim(address)) > 0),
  landlord_name text NOT NULL CHECK (length(trim(landlord_name)) > 0),
  ownership text NOT NULL CHECK (ownership IN ('personal', 'sci'))
);
CREATE TABLE leases (
  id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  property_id bigint NOT NULL REFERENCES properties(id),
  tenant_name text NOT NULL CHECK (length(trim(tenant_name)) > 0),
  tenant_email text,
  bank_reference text NOT NULL UNIQUE CHECK (length(trim(bank_reference)) > 0),
  start_on date NOT NULL,
  end_on date CHECK (end_on IS NULL OR end_on >= start_on),
  rent_cents bigint NOT NULL CHECK (rent_cents >= 0),
  charges_cents bigint NOT NULL CHECK (charges_cents >= 0),
  CHECK (rent_cents > 0 OR charges_cents > 0)
);
CREATE UNIQUE INDEX one_open_lease_per_property ON leases(property_id) WHERE end_on IS NULL;
CREATE TABLE rent_dues (
  id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  lease_id bigint NOT NULL REFERENCES leases(id),
  period_start date NOT NULL,
  period_end date NOT NULL CHECK (period_end >= period_start),
  due_on date NOT NULL,
  rent_cents bigint NOT NULL CHECK (rent_cents >= 0),
  charges_cents bigint NOT NULL CHECK (charges_cents >= 0),
  CHECK (rent_cents > 0 OR charges_cents > 0),
  UNIQUE (lease_id, period_start)
);
CREATE TABLE payments (
  id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  due_id bigint NOT NULL REFERENCES rent_dues(id),
  external_reference text NOT NULL UNIQUE CHECK (length(trim(external_reference)) > 0),
  received_on date NOT NULL,
  amount_cents bigint NOT NULL CHECK (amount_cents > 0)
);
CREATE INDEX payments_due_idx ON payments(due_id);
CREATE TABLE receipts (
  due_id bigint PRIMARY KEY REFERENCES rent_dues(id),
  issued_on date NOT NULL,
  pdf bytea NOT NULL CHECK (octet_length(pdf) > 0)
);
