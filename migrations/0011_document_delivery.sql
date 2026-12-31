-- A request is optional: generating a PDF and recording a signed handover are separate events.
ALTER TABLE receipt_requests ALTER COLUMN requested_on DROP NOT NULL,
    ADD signed_confirmed boolean NOT NULL DEFAULT false;
-- Previous HTTP handovers already required an explicit signature confirmation.
UPDATE receipt_requests SET signed_confirmed=true WHERE delivered_on IS NOT NULL;
ALTER TABLE receipt_requests ADD CHECK (signed_confirmed = (delivered_on IS NOT NULL));

-- A missing row on an already issued PDF means historical delivery is unknown.
-- New issuance inserts its pending row in the same transaction as the PDF.
CREATE TABLE payment_receipt_deliveries (
    payment_id bigint PRIMARY KEY REFERENCES payment_receipts(payment_id),
    email_agreed boolean NOT NULL DEFAULT false,
    delivered_on date,
    channel text CHECK (channel IN ('paper', 'email')),
    signed_confirmed boolean NOT NULL DEFAULT false,
    CHECK ((delivered_on IS NULL) = (channel IS NULL)),
    CHECK (channel <> 'email' OR email_agreed),
    CHECK (signed_confirmed = (delivered_on IS NOT NULL))
);
