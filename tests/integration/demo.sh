#!/usr/bin/env bash
# Verify the disposable seeded demo through its HTTP and PostgreSQL entry points.
set -euo pipefail
cd "$(dirname "$0")/../.."
stack=(docker compose -p portfolio-demo -f compose.demo.yml)
base=http://127.0.0.1:8082
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
sql() {
  "${stack[@]}" exec -T demo-db psql -X -qAt -U postgres -d portfolio_demo -v ON_ERROR_STOP=1 -c "$1"
}
[[ $(sql 'SELECT current_database()') == portfolio_demo ]]
[[ $(sql 'SELECT count(*) FROM properties') == 6 ]]
[[ $(sql 'SELECT count(*) FROM leases') == 8 ]]
[[ $(sql 'SELECT count(*) FROM rent_dues') -ge 50 ]]
[[ $(sql 'SELECT count(*) FROM receipts') -ge 40 ]]
[[ $(sql "SELECT count(*) FROM pending_periods WHERE partial") == 1 ]]
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE period_start >= date_trunc('month',current_date) AND paid=expected AND NOT issued") == 1 ]]
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE period_start >= date_trunc('month',current_date) AND paid>0 AND paid<expected") == 1 ]]
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE period_start >= date_trunc('month',current_date) AND paid>expected") == 1 ]]
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE period_start >= date_trunc('month',current_date) AND paid=0") == 2 ]]
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE period_start < date_trunc('month',current_date) AND due_on < current_date AND paid<expected") == 1 ]]
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE period_start < date_trunc('month',current_date) AND paid=expected AND NOT issued") == 0 ]]
[[ $(sql "SELECT count(*) FROM payments WHERE external_reference LIKE 'DEMO-CURRENT-%'") == 4 ]]
[[ $(sql "SELECT count(*) FROM leases WHERE start_on>current_date") == 1 ]]
[[ $(sql 'SELECT count(*) FROM payment_receipts') == 2 ]]
[[ $(sql 'SELECT count(*) FROM payment_receipt_ledger WHERE receipt_issued AND final_receipt_issued') == 1 ]]
[[ $(sql 'SELECT count(*) FROM payment_receipt_ledger WHERE receipt_eligible AND NOT receipt_issued AND NOT final_receipt_issued') == 1 ]]


curl -fsS "$base/" -o "$tmp/dashboard"
grep -q 'Démonstration · données fictives' "$tmp/dashboard"
grep -q 'Quittance à générer' "$tmp/dashboard"
grep -q 'Reçu à générer' "$tmp/dashboard"
grep -q 'Périodes à confirmer' "$tmp/dashboard"
grep -q 'Trop-perçu' "$tmp/dashboard"
curl -fsS "$base/properties?filter=vacant" -o "$tmp/vacant"
grep -q 'Le Belvédère' "$tmp/vacant"
curl -fsS "$base/rent?filter=partial" -o "$tmp/partial"
grep -q 'Maison Azur' "$tmp/partial"
curl -fsS "$base/documents" -o "$tmp/documents"
grep -q 'Télécharger PDF' "$tmp/documents"
grep -q 'Reçus de paiement partiel' "$tmp/documents"
grep -q 'Remplacé par la quittance' "$tmp/documents"

id=$(sql "SELECT id FROM properties WHERE label='Les Amandiers'")
curl -fsS "$base/properties/$id/leases" -o "$tmp/leases"
grep -q 'Émilie Aurore' "$tmp/leases"
grep -q 'Alix Mirage' "$tmp/leases"
grep -q 'Terminé' "$tmp/leases"
id=$(sql 'SELECT due_id FROM receipts ORDER BY due_id LIMIT 1')
curl -fsS "$base/receipts/$id" -o "$tmp/receipt.pdf"
[[ $(head -c 5 "$tmp/receipt.pdf") == '%PDF-' ]]
id=$(sql 'SELECT payment_id FROM payment_receipts ORDER BY payment_id LIMIT 1')
curl -fsS "$base/payment-receipts/$id" -o "$tmp/partial-receipt.pdf"
[[ $(head -c 5 "$tmp/partial-receipt.pdf") == '%PDF-' ]]


echo 'Demo passed: realistic portfolio, historical and future leases, settlements, pending partial period and archived PDF receipts.'
