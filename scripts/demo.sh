#!/usr/bin/env bash
# The standalone demo stack has no production volumes or connection settings.
set -euo pipefail
cd "$(dirname "$0")/.."
stack=(docker compose -p portfolio-demo -f compose.demo.yml)
"${stack[@]}" up --build -d
base=http://127.0.0.1:8082
for attempt in {1..30}; do
  if curl -fs "$base/readyz"; then break; fi
  sleep 1
done
curl -fsS "$base/readyz"
"${stack[@]}" exec -T demo-db psql -U postgres -d portfolio_demo -v ON_ERROR_STOP=1 <<'SQL'
BEGIN;
DO $$
BEGIN
 IF current_database() <> 'portfolio_demo' THEN RAISE EXCEPTION 'Demo only'; END IF;
 IF EXISTS(SELECT FROM properties) OR EXISTS(SELECT FROM landlord) THEN RETURN; END IF;
 INSERT INTO landlord(name,address,email,phone) VALUES ('Lou Fable','1 place Imaginaire, Ville-Rêve','lou@example.invalid','');
 INSERT INTO properties(label,address,kind,surface,rooms,ownership,use_profile,landlord_name)
 SELECT label,address,kind,surface,rooms,'personal',true,'Lou Fable' FROM (VALUES
 ('Les Amandiers','7 allée des Nuages, Ville-Rêve','Appartement',54,3),
 ('Maison Azur','2 rue du Ciel, Port-Lune','Maison',95,5),
 ('Studio Iris','9 impasse du Songe, Ville-Rêve','Studio',24,1),
 ('Le Belvédère','8 quai des Brumes, Port-Lune','Appartement',43,2)
 ) v(label,address,kind,surface,rooms);
 INSERT INTO leases(property_id,tenant_name,start_on,rent_cents,charges_cents,kind,charge_type,due_day,deposit_cents)
 SELECT p.id,v.tenant,date_trunc('month',current_date),v.rent,5000,'empty','provisions',1,v.rent
 FROM properties p JOIN (VALUES ('Les Amandiers','Alix Mirage',85000),('Maison Azur','Camille Songe',115000),('Studio Iris','Noé Fable',52000)) v(label,tenant,rent) USING(label);
 INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents)
 SELECT lease_id,period_start,period_end,due_on,rent_cents,charges_cents FROM pending_periods WHERE NOT partial;
 INSERT INTO payments(due_id,external_reference,amount_cents,received_on)
 SELECT id,'demo-'||id,CASE WHEN label='Maison Azur' THEN 40000 ELSE expected END,current_date
 FROM rent_ledger WHERE label <> 'Studio Iris';
END $$;
COMMIT;
SQL
echo "Demo ready at $base"
