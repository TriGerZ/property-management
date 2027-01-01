BEGIN;
CREATE SCHEMA upgrade_test;
SET LOCAL search_path=upgrade_test;
\i migrations/0001_initial.sql
INSERT INTO properties(label,address,landlord_name,ownership) VALUES('Legacy','Fictional','Owner','personal');
INSERT INTO leases(property_id,tenant_name,bank_reference,start_on,end_on,rent_cents,charges_cents)
VALUES (1,'Tenant','original','2024-01-15','2024-03-15',10000,500);
-- A real schema-2 lease used a forfait when the due was created. Its
-- current contractual mode was subsequently changed before migration 0006.
\i migrations/0002_portfolio.sql
UPDATE leases SET kind='furnished',charge_type='flat';
INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents)
VALUES (1,'2024-01-15','2024-02-14','2024-01-15',10000,500);
INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES(1,'old','2024-01-15',10500);
INSERT INTO receipts(due_id,issued_on,pdf) VALUES(1,'2024-01-15','archived');
\i migrations/0003_receipt_details.sql
\i migrations/0004_payment_receipts.sql
\i migrations/0005_document_recipient_snapshots.sql
-- Simulate an existing lease whose charge mode is now known, but may have changed.
UPDATE leases SET charge_type='provisions';
\i migrations/0006_due_charge_type.sql
\i migrations/0007_ledger_history.sql
\i migrations/0008_lease_reviews.sql
\i migrations/0009_financial_tracking.sql
\i migrations/0010_protected_departures.sql
INSERT INTO receipt_requests(due_id,requested_on,email_agreed,delivered_on,channel)
VALUES(1,'2024-01-15',true,'2024-01-16','email');
\i migrations/0011_document_delivery.sql
DO $$
BEGIN
 ASSERT NOT EXISTS (SELECT FROM pending_periods);
 ASSERT EXISTS (SELECT FROM leases WHERE financial_tracking AND tracking_start_on IS NULL);
 ASSERT EXISTS (SELECT FROM payments WHERE external_reference='old' AND amount_cents=10500 AND received_on='2024-01-15');
 ASSERT NOT EXISTS (SELECT FROM rent_dues WHERE reconciliation_required);
 ASSERT EXISTS (SELECT FROM leases WHERE departure_on IS NULL AND keys_returned_on IS NULL);
 ASSERT EXISTS (SELECT FROM receipts WHERE pdf='archived' AND tenant_name_at_issue IS NULL);
 ASSERT NOT EXISTS (SELECT FROM payment_receipts);
 ASSERT EXISTS (SELECT FROM receipt_requests WHERE due_id=1 AND requested_on='2024-01-15' AND delivered_on='2024-01-16' AND signed_confirmed AND channel='email');
 ASSERT NOT EXISTS (SELECT FROM payment_receipt_deliveries);
 ASSERT EXISTS (SELECT FROM payment_receipt_ledger WHERE payment_id=1 AND final_receipt_issued AND NOT receipt_eligible);
 ASSERT EXISTS (SELECT FROM rent_ledger WHERE issued AND paid=expected AND NOT charge_type_known);
 ASSERT EXISTS (SELECT FROM rent_dues WHERE charge_type IS NULL);
 ASSERT EXISTS (SELECT FROM leases WHERE charge_type='provisions');
 ASSERT EXISTS (SELECT FROM properties WHERE NOT use_profile AND landlord_name='Owner' AND landlord_address='');
 ASSERT EXISTS (SELECT FROM leases WHERE tenant_postal_address='');
 UPDATE leases SET due_day=4;
 ASSERT (SELECT count(*) FROM pending_periods)=2;
 ASSERT EXISTS (SELECT FROM pending_periods WHERE period_start='2024-02-15' AND period_end='2024-02-29' AND partial);
 ASSERT NOT EXISTS (SELECT FROM rent_dues WHERE identity_confirmed);
 ASSERT EXISTS (SELECT FROM pending_periods WHERE period_start='2024-03-01' AND partial);
 -- Exercise payment ordering when a bank credit is recorded late and two
 -- credits arrive the same day. The last credit settles exactly.
 INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type)
 VALUES(1,'2024-03-01','2024-03-15','2024-03-01',10000,500,'provisions');
 UPDATE leases SET charge_type='flat';
 ASSERT EXISTS (SELECT FROM rent_dues WHERE id=2 AND charge_type='provisions');
 ASSERT EXISTS (SELECT FROM rent_ledger WHERE id=2 AND charge_type_known);
 ASSERT EXISTS (SELECT FROM rent_dues WHERE id=1 AND charge_type IS NULL);
 INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES
 (2,'ORDER-1','2024-03-05',4000),(2,'ORDER-2','2024-03-05',2000),
 (2,'ORDER-BACKDATED','2024-03-03',1000),(2,'ORDER-FINAL','2024-03-06',3500);
 ASSERT EXISTS (SELECT FROM payment_receipt_ledger WHERE external_reference='ORDER-BACKDATED' AND paid_to_date=1000 AND receipt_eligible);
 ASSERT EXISTS (SELECT FROM payment_receipt_ledger WHERE external_reference='ORDER-1' AND paid_to_date=5000 AND receipt_eligible);
 ASSERT EXISTS (SELECT FROM payment_receipt_ledger WHERE external_reference='ORDER-2' AND paid_to_date=7000 AND receipt_eligible);
 ASSERT EXISTS (SELECT FROM payment_receipt_ledger WHERE external_reference='ORDER-FINAL' AND paid_to_date=10500 AND NOT receipt_eligible);

END $$;
-- A version-8 refund has no verified date. The migration must preserve its
-- allocation, receipt bytes and unknown date; it must not use the revision timestamp.
INSERT INTO payments(due_id,external_reference,received_on,amount_cents)
VALUES (2,'LEGACY-REFUND','2024-03-07',1500);
INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason)
SELECT id,2,2,1000,received_on,'refund','Legacy refund' FROM payments WHERE external_reference='LEGACY-REFUND';
\i migrations/0012_payment_proration.sql
DO $$
BEGIN
 ASSERT EXISTS (SELECT FROM payment_changes WHERE kind='refund' AND refund_on IS NULL AND refund_cents IS NULL);
 ASSERT EXISTS (SELECT FROM allocated_payments WHERE external_reference='LEGACY-REFUND' AND amount_cents=1000 AND received_on='2024-03-07');
 ASSERT EXISTS (SELECT FROM payments WHERE external_reference='LEGACY-REFUND' AND amount_cents=1500);
 ASSERT NOT EXISTS (SELECT FROM leases WHERE partial_terms_known);
 ASSERT EXISTS (SELECT FROM receipts WHERE pdf='archived');
END $$;
\i migrations/0013_effective_lease_terms.sql
DO $$
BEGIN
 ASSERT NOT EXISTS (SELECT FROM lease_term_history);
 ASSERT EXISTS (SELECT FROM receipts WHERE pdf='archived');
 ASSERT NOT EXISTS (SELECT FROM leases WHERE financial_tracking AND (rent_cents IS NULL OR charges_cents IS NULL));
END $$;
\i migrations/0014_due_snapshot_changes.sql
DO $$ BEGIN ASSERT NOT EXISTS (SELECT FROM due_snapshot_changes); END $$;
\i migrations/0015_unallocated_bank_credits.sql
DO $$
BEGIN
 ASSERT NOT EXISTS (SELECT FROM bank_credit_states);
 ASSERT EXISTS (SELECT FROM payments WHERE external_reference='old' AND due_id=1 AND bank_source IS NULL AND bank_ownership IS NULL);
 ASSERT EXISTS (SELECT FROM allocated_payments WHERE external_reference='old' AND due_id=1 AND amount_cents=10500 AND received_on='2024-01-15');
 ASSERT EXISTS (SELECT FROM allocated_payments WHERE external_reference='LEGACY-REFUND' AND amount_cents=1000 AND received_on='2024-03-07');
 ASSERT EXISTS (SELECT FROM receipts WHERE pdf='archived');
 INSERT INTO payments(external_reference,received_on,amount_cents,bank_source) VALUES('NEW-STANDALONE','2024-04-01',1000,'Test statement');
 ASSERT EXISTS (SELECT FROM bank_credit_states WHERE external_reference='NEW-STANDALONE' AND due_id IS NULL AND amount_cents=1000);
 ASSERT NOT EXISTS (SELECT FROM allocated_payments WHERE external_reference='NEW-STANDALONE');
END $$;
\i migrations/0016_document_reviews.sql
DO $$
BEGIN
 ASSERT NOT EXISTS (SELECT FROM document_review_events);
 ASSERT NOT EXISTS (SELECT FROM document_rectification_pdfs);
 ASSERT EXISTS (SELECT FROM receipts WHERE due_id=1 AND pdf='archived');
 ASSERT EXISTS (SELECT FROM receipt_requests WHERE due_id=1 AND delivered_on='2024-01-16' AND signed_confirmed AND channel='email');
 ASSERT EXISTS (SELECT FROM bank_credit_states WHERE external_reference='NEW-STANDALONE' AND due_id IS NULL AND amount_cents=1000);
 ASSERT NOT EXISTS (SELECT FROM allocated_payments WHERE external_reference='NEW-STANDALONE');
END $$;
-- A version-16 first match must remain the independently verified owner.
INSERT INTO payments(external_reference,received_on,amount_cents,bank_source) VALUES('PREFIX16-MATCH','2024-03-05',1200,'Fictitious statement');
INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason,bank_ownership,bank_owner_name,bank_owner_address)
SELECT id,NULL,2,amount_cents,received_on,'allocate','Fictitious verification','personal','Fictitious owner','Fictitious address'
FROM payments WHERE external_reference='PREFIX16-MATCH';
\i migrations/0017_released_bank_credits.sql
DO $$
BEGIN
 ASSERT EXISTS (SELECT FROM bank_credit_states WHERE external_reference='NEW-STANDALONE' AND due_id IS NULL AND amount_cents=1000);
 ASSERT EXISTS (SELECT FROM allocated_payments WHERE external_reference='old' AND due_id=1 AND amount_cents=10500 AND received_on='2024-01-15');
 ASSERT EXISTS (SELECT FROM receipts WHERE due_id=1 AND pdf='archived');
 ASSERT EXISTS (SELECT FROM payment_changes WHERE kind='refund' AND refund_on IS NULL AND refund_cents IS NULL);
 ASSERT EXISTS (SELECT FROM bank_credit_states WHERE external_reference='PREFIX16-MATCH' AND due_id=2 AND original_ownership IS NULL AND verified_ownership='personal' AND verified_owner_name='Fictitious owner');
END $$;
\i migrations/0018_receipt_request_changes.sql
DO $$
BEGIN
 ASSERT NOT EXISTS (SELECT FROM receipt_request_changes);
 ASSERT EXISTS (SELECT FROM receipt_requests WHERE due_id=1 AND requested_on='2024-01-15' AND delivered_on='2024-01-16' AND signed_confirmed AND channel='email');
 ASSERT EXISTS (SELECT FROM receipt_request_state WHERE due_id=1 AND issued_on IS NOT NULL AND delivery_tracked AND consent AND requested_on='2024-01-15');
 ASSERT EXISTS (SELECT FROM receipts WHERE pdf='archived');
END $$;
\i migrations/0019_deposit_basis.sql
DO $$
BEGIN
 ASSERT NOT EXISTS (SELECT FROM lease_deposit_basis_changes);
 ASSERT NOT EXISTS (SELECT FROM leases WHERE deposit_basis_rent_cents IS NOT NULL OR deposit_basis_kind IS NOT NULL OR deposit_basis_advance_months IS NOT NULL OR deposit_basis_provisional);
 ASSERT EXISTS (SELECT FROM receipts WHERE pdf='archived');
 ASSERT EXISTS (SELECT FROM receipt_request_state WHERE due_id=1 AND issued_on IS NOT NULL AND delivery_tracked AND consent AND requested_on='2024-01-15');
 ASSERT EXISTS (SELECT FROM bank_credit_states WHERE external_reference='PREFIX16-MATCH' AND verified_owner_name='Fictitious owner');
END $$;
ROLLBACK;
