BEGIN;
CREATE SCHEMA upgrade_test;
SET LOCAL search_path=upgrade_test;
\i migrations/0001_initial.sql
INSERT INTO properties(label,address,landlord_name,ownership) VALUES('Legacy','Fictional','Owner','personal');
INSERT INTO leases(property_id,tenant_name,bank_reference,start_on,end_on,rent_cents,charges_cents)
VALUES (1,'Tenant','original','2024-01-15','2024-03-15',10000,500);
INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents)
VALUES (1,'2024-01-15','2024-02-14','2024-01-15',10000,500);
INSERT INTO payments(due_id,external_reference,received_on,amount_cents) VALUES(1,'old','2024-01-15',10500);
INSERT INTO receipts(due_id,issued_on,pdf) VALUES(1,'2024-01-15','archived');
\i migrations/0002_portfolio.sql
\i migrations/0003_receipt_details.sql
\i migrations/0004_payment_receipts.sql
DO $$
BEGIN
 ASSERT NOT EXISTS (SELECT FROM pending_periods);
 ASSERT EXISTS (SELECT FROM receipts WHERE pdf='archived');
 ASSERT NOT EXISTS (SELECT FROM payment_receipts);
 ASSERT EXISTS (SELECT FROM payment_receipt_ledger WHERE payment_id=1 AND final_receipt_issued AND NOT receipt_eligible);
 ASSERT EXISTS (SELECT FROM rent_ledger WHERE issued AND paid=expected);
 ASSERT EXISTS (SELECT FROM properties WHERE NOT use_profile AND landlord_name='Owner' AND landlord_address='');
 ASSERT EXISTS (SELECT FROM leases WHERE tenant_postal_address='');
 UPDATE leases SET due_day=4;
 ASSERT (SELECT count(*) FROM pending_periods)=1;
 ASSERT EXISTS (SELECT FROM pending_periods WHERE period_start='2024-03-01' AND partial);
END $$;
ROLLBACK;
