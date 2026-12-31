-- Original PDFs are immutable. These records keep correction declarations and
-- references to separately retained rectification evidence, not replacements.
CREATE TABLE document_review_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    receipt_due_id bigint REFERENCES receipts(due_id),
    payment_receipt_id bigint REFERENCES payment_receipts(payment_id),
    kind text NOT NULL CHECK (kind IN ('delivery', 'rectification_open', 'rectification_resolved')),
    reason text NOT NULL CHECK (length(trim(reason)) BETWEEN 1 AND 200),
    old_requested_on date,
    old_email_agreed boolean,
    old_delivered_on date,
    old_channel text CHECK (old_channel IN ('paper', 'email')),
    new_requested_on date,
    new_email_agreed boolean,
    new_delivered_on date,
    new_channel text CHECK (new_channel IN ('paper', 'email')),
    evidence_on date,
    evidence_reference text,
    recorded_at timestamptz NOT NULL DEFAULT now(),
    CHECK (num_nonnulls(receipt_due_id, payment_receipt_id) = 1),
    CHECK ((old_delivered_on IS NULL) = (old_channel IS NULL)),
    CHECK ((new_delivered_on IS NULL) = (new_channel IS NULL)),
    CHECK (old_channel <> 'email' OR old_email_agreed),
    CHECK (new_channel <> 'email' OR new_email_agreed),
    CHECK ((kind = 'delivery') = (old_email_agreed IS NOT NULL AND new_email_agreed IS NOT NULL)),
    CHECK ((kind = 'rectification_resolved') = (evidence_on IS NOT NULL
        AND evidence_reference IS NOT NULL AND length(trim(evidence_reference)) BETWEEN 1 AND 200))
);
CREATE INDEX document_reviews_receipt ON document_review_events(receipt_due_id, id DESC);
CREATE INDEX document_reviews_partial ON document_review_events(payment_receipt_id, id DESC);
