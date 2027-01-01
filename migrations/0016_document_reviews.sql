-- Original PDFs are immutable. These records keep correction declarations and
-- references to separately retained rectification evidence, not replacements.
CREATE TABLE document_review_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    receipt_due_id bigint REFERENCES receipts(due_id),
    payment_receipt_id bigint REFERENCES payment_receipts(payment_id),
    kind text NOT NULL CHECK (kind IN ('delivery', 'rectification_open', 'rectification_resolved', 'rectification_cancelled', 'rectification_delivery')),
    rectification_event_id bigint REFERENCES document_review_events(id),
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
    CHECK ((kind IN ('delivery', 'rectification_delivery')) = (new_email_agreed IS NOT NULL)),
    CHECK (old_email_agreed IS NOT NULL OR num_nonnulls(old_requested_on, old_delivered_on, old_channel) = 0),
    CHECK ((kind = 'rectification_delivery') = (rectification_event_id IS NOT NULL)),
    CHECK ((kind = 'rectification_resolved') = (evidence_on IS NOT NULL
        AND evidence_reference IS NOT NULL AND length(trim(evidence_reference)) BETWEEN 1 AND 200))
);
CREATE INDEX document_reviews_receipt ON document_review_events(receipt_due_id, id DESC);
CREATE INDEX document_reviews_partial ON document_review_events(payment_receipt_id, id DESC);

-- One explicitly verified external PDF per rectification event. A later
-- rectification has a different event, never an update to an archived file.
CREATE TABLE document_rectification_pdfs (
    review_event_id bigint PRIMARY KEY REFERENCES document_review_events(id),
    pdf bytea NOT NULL CHECK (octet_length(pdf) BETWEEN 16 AND 2097152),
    archived_at timestamptz NOT NULL DEFAULT now()
);
