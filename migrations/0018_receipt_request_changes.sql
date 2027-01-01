-- Correct operator declarations before issue without erasing their history.
-- The projection is retained even when a request is withdrawn as erroneous.
CREATE TABLE receipt_request_changes (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    due_id bigint NOT NULL REFERENCES rent_dues(id),
    old_requested_on date,
    old_email_agreed boolean NOT NULL,
    new_requested_on date,
    new_email_agreed boolean NOT NULL,
    reason text NOT NULL CHECK (length(trim(reason)) BETWEEN 1 AND 200),
    recorded_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((old_requested_on, old_email_agreed) IS DISTINCT FROM
           (new_requested_on, new_email_agreed))
);
CREATE INDEX receipt_request_changes_due ON receipt_request_changes(due_id, id DESC);

-- The token reflects the same projection presented in the detail view. A due
-- edit, request update, or issuance invalidates a previously rendered form.
CREATE VIEW receipt_request_state AS
SELECT d.id AS due_id,
       concat(d.id, ':', d.xmin::text, ':', coalesce(h.xmin::text, '-'), ':',
              (r.due_id IS NOT NULL)::text) AS request_revision,
       h.requested_on, coalesce(h.email_agreed,false) AS consent,
       h.delivered_on, h.channel, h.due_id IS NOT NULL AS delivery_tracked,
       r.issued_on
FROM rent_dues d LEFT JOIN receipt_requests h ON h.due_id=d.id
LEFT JOIN receipts r ON r.due_id=d.id;
