-- Fictional demo portfolio only. Dates are relative to the database's current month.
BEGIN;
DO $$
DECLARE
    demo_month date := date_trunc('month', current_date)::date;
BEGIN
    IF current_database() <> 'portfolio_demo' THEN
        RAISE EXCEPTION 'Demo dataset can only be loaded into portfolio_demo';
    END IF;
    PERFORM pg_advisory_xact_lock(hashtext('property-management-demo-seed'));
    IF EXISTS (SELECT FROM properties) OR EXISTS (SELECT FROM landlord) THEN
        RETURN;
    END IF;

    INSERT INTO landlord(name,address,email,phone,receipt_city)
    VALUES ('Lou Fable','1 place Imaginaire, Ville-Rêve','lou@example.invalid','','Ville-Rêve');

    INSERT INTO properties(label,address,kind,surface,rooms,ownership,use_profile,landlord_name,landlord_address)
    VALUES
        ('Les Amandiers','7 allée des Nuages, Ville-Rêve','Appartement',54.50,3,'personal',true,'Lou Fable',''),
        ('Maison Azur','2 rue du Ciel, Port-Lune','Maison',95,5,'personal',true,'Lou Fable',''),
        ('Studio Iris','9 impasse du Songe, Ville-Rêve','Studio',24,1,'personal',true,'Lou Fable',''),
        ('Le Belvédère','8 quai des Brumes, Port-Lune','Appartement',43,2,'personal',true,'Lou Fable',''),
        ('Les Terrasses','3 avenue des Étoiles, Port-Lune','Appartement',62,3,'sci',false,'SCI Imaginaire','3 place des Lunes, Port-Lune'),
        ('Les Érables','11 passage du Levant, Ville-Rêve','Appartement',38,2,'personal',true,'Lou Fable','');

    INSERT INTO leases(
        property_id,tenant_name,tenant_email,bank_reference,start_on,end_on,
        rent_cents,charges_cents,kind,charge_type,due_day,deposit_cents,advance_months,
        deposit_basis_rent_cents,deposit_basis_kind,deposit_basis_advance_months
    )
    SELECT p.id,v.tenant,v.email,v.reference,v.start_on,v.end_on,
           v.rent,v.charges,v.kind,v.charge_type,v.due_day,v.deposit,1,
           v.rent,v.kind,1
    FROM properties p JOIN (VALUES
        -- A change of tenant at a month boundary, with different rental amounts.
        ('Les Amandiers','Émilie Aurore','emilie@example.invalid','DEMO-AMANDIERS-PREVIOUS',
            demo_month-interval '15 months',demo_month-interval '6 months'-interval '1 day',
            78000,6500,'empty','provisions',5,78000),
        ('Les Amandiers','Alix Mirage','alix@example.invalid','DEMO-AMANDIERS-CURRENT',
            demo_month-interval '6 months',NULL,85000,7500,'empty','provisions',5,85000),
        ('Maison Azur','Camille et Robin Songe','camille@example.invalid','DEMO-AZUR',
            demo_month-interval '11 months',NULL,115000,9000,'empty','provisions',5,115000),
        ('Studio Iris','Noé Fable','noe@example.invalid','DEMO-IRIS',
            demo_month-interval '9 months',NULL,52000,4500,'furnished','flat',3,104000),
        -- A vacant property: one historical lease with confirmed partial months,
        -- followed by a planned future tenant.
        ('Le Belvédère','Sacha Brume','sacha@example.invalid','DEMO-BELVEDERE-PREVIOUS',
            demo_month-interval '12 months'+interval '9 days',
            demo_month-interval '4 months'+interval '11 days',
            72000,6000,'empty','provisions',5,72000),
        ('Le Belvédère','Jade Lueur','jade@example.invalid','DEMO-BELVEDERE-NEXT',
            demo_month+interval '1 month',NULL,76000,6500,'empty','provisions',5,76000),
        ('Les Terrasses','Alex Rivage','alex@example.invalid','DEMO-TERRASSES',
            demo_month-interval '10 months',NULL,98000,8500,'empty','provisions',10,98000),
        -- A mid-month move-in still awaiting the owner's agreed first rent.
        ('Les Érables','Charlie Horizon','charlie@example.invalid','DEMO-ERABLES',
            demo_month-interval '1 month'+interval '14 days',NULL,
            69000,5000,'furnished','flat',31,138000)
    ) v(label,tenant,email,reference,start_on,end_on,rent,charges,kind,charge_type,due_day,deposit)
        USING (label);

    -- Other incomplete historical periods have explicitly agreed, prorated test
    -- amounts. The first period of Les Érables remains pending for the demo.
    INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type)
    SELECT m.lease_id,m.period_start,m.period_end,greatest(m.due_on,m.period_start),
        CASE WHEN partial THEN
            round(m.rent_cents::numeric*(m.period_end-m.period_start+1)/
                extract(day FROM date_trunc('month',m.period_start)+interval '1 month - 1 day'))::bigint
            ELSE m.rent_cents END,
        CASE WHEN partial THEN
            round(m.charges_cents::numeric*(m.period_end-m.period_start+1)/
                extract(day FROM date_trunc('month',m.period_start)+interval '1 month - 1 day'))::bigint
            ELSE m.charges_cents END,m.scheduled_charge_type
    FROM pending_periods m JOIN leases l ON l.id=m.lease_id
    WHERE NOT (m.partial AND l.bank_reference='DEMO-ERABLES');

    -- All seeded identities are known fictional historical facts.
    UPDATE rent_dues SET identity_confirmed=true;

    -- Historical receipts will be generated by the real HTTP receipt handler.
    -- Keep an outstanding balance from a prior month and a late but fully paid
    -- historical rent so the global action list and filters can be exercised.
    INSERT INTO payments(due_id,external_reference,amount_cents,received_on)
    SELECT id,'DEMO-ARCHIVE-'||id,
        CASE WHEN label='Les Amandiers' AND period_start>=demo_month-interval '1 month'
             THEN expected/2 ELSE expected END,
        least(current_date,greatest(period_start,due_on)+
            CASE WHEN label='Les Terrasses' AND period_start>=demo_month-interval '1 month'
                 THEN 8 ELSE 0 END)
    FROM rent_ledger
    WHERE period_start < demo_month
      AND NOT (label='Studio Iris' AND period_start>=demo_month-interval '1 month');

    -- A historical split payment has a receipt that is superseded by
    -- the final quittance. The receipt is kept in the document archive.
    INSERT INTO payments(due_id,external_reference,amount_cents,received_on)
    SELECT id,'DEMO-ARCHIVE-'||id||'-2',expected-expected/2,due_on+1
    FROM rent_ledger
    WHERE label='Les Amandiers' AND period_start>=demo_month-interval '1 month'
      AND period_start<demo_month;

    -- The current month covers a two-part settlement (receipt not yet issued),
    -- a partial payment, two unpaid rents, and an overpayment to reconcile.
    INSERT INTO payments(due_id,external_reference,amount_cents,received_on)
    SELECT id,'DEMO-CURRENT-'||id||'-1',
        CASE label WHEN 'Les Amandiers' THEN expected*3/5
                   WHEN 'Maison Azur' THEN 40000
                   WHEN 'Les Terrasses' THEN expected+2500 END,
        least(current_date,greatest(period_start,due_on))
    FROM rent_ledger
    WHERE period_start>=demo_month
      AND label IN ('Les Amandiers','Maison Azur','Les Terrasses');

    INSERT INTO payments(due_id,external_reference,amount_cents,received_on)
    SELECT id,'DEMO-CURRENT-'||id||'-2',expected-expected*3/5,current_date
    FROM rent_ledger WHERE period_start>=demo_month AND label='Les Amandiers';
END $$;
COMMIT;

-- Issue the selected partial receipts before the related full rent receipts.
-- On repeated launches, preserve existing PDFs and user-created payments.
SELECT kind,id FROM (
    SELECT 'partial' AS kind,payment_id AS id
    FROM payment_receipt_ledger
    WHERE receipt_eligible AND NOT receipt_issued AND NOT final_receipt_issued
      AND label='Les Amandiers'
      AND ((period_start>=date_trunc('month',current_date)
            AND external_reference='DEMO-CURRENT-'||due_id||'-1')
        OR (period_start>=date_trunc('month',current_date)-interval '1 month'
            AND external_reference='DEMO-ARCHIVE-'||due_id))
    UNION ALL
    SELECT 'full' AS kind,l.id
    FROM rent_ledger l
    WHERE l.paid=l.expected AND NOT l.issued AND EXISTS (
        SELECT FROM payments p
        WHERE p.due_id=l.id AND p.external_reference='DEMO-ARCHIVE-'||l.id
    )
) actions ORDER BY kind DESC,id;
