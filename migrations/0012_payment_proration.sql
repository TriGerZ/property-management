-- An actual refund is a separate cash event, not a change to the original credit date.
-- Existing refund revisions have no confirmed event date; leave those fields unknown.
ALTER TABLE payment_changes
    ADD refund_on date,
    ADD refund_cents bigint,
    ADD CHECK ((refund_on IS NULL AND refund_cents IS NULL) OR
        (kind='refund' AND refund_on IS NOT NULL AND refund_cents IS NOT NULL
         AND refund_cents>0 AND refund_on>=received_on));

-- Only contemporary terms explicitly entered when creating a lease support a
-- prefilled partial-period proposal. Do not infer terms for migrated leases.
ALTER TABLE leases ADD partial_terms_known boolean NOT NULL DEFAULT false;

CREATE FUNCTION invalidate_partial_terms() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.start_on,NEW.end_on,NEW.rent_cents,NEW.charges_cents,NEW.charge_type,NEW.due_day,NEW.financial_tracking,NEW.tracking_start_on)
       IS DISTINCT FROM
       (OLD.start_on,OLD.end_on,OLD.rent_cents,OLD.charges_cents,OLD.charge_type,OLD.due_day,OLD.financial_tracking,OLD.tracking_start_on)
    THEN
        NEW.partial_terms_known := false;
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER invalidate_partial_terms BEFORE UPDATE ON leases
FOR EACH ROW EXECUTE FUNCTION invalidate_partial_terms();
