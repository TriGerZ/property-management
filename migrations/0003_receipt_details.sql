-- Keep previously issued PDFs and historical records unchanged.
ALTER TABLE landlord ADD receipt_city text NOT NULL DEFAULT '';
ALTER TABLE properties ADD landlord_address text NOT NULL DEFAULT '';
ALTER TABLE leases ADD tenant_postal_address text NOT NULL DEFAULT '';
