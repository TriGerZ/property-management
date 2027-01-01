#!/usr/bin/env bash
# Verify the disposable seeded demo through its HTTP and PostgreSQL entry points.
set -euo pipefail
cd "$(dirname "$0")/../.."
base="${TEST_BASE_URL:?Set disposable demo URL}"
token="${INTEGRATION_TEST_TOKEN:?Set disposable demo token}"
db_container="${TEST_DB_CONTAINER:?Set disposable demo database container}"
[[ "$base" =~ ^http://127\.0\.0\.1:[0-9]+$ ]]
[[ "$(curl --noproxy '*' -fsS --max-time 10 -H "X-Integration-Test-Token: $token" "$base/integration-check")" == property-management:disposable-ready ]]
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
sql() {
  docker exec "$db_container" sh /opt/pm/as-owner.sh psql -X -qAt -U property_manager -d portfolio_demo -v ON_ERROR_STOP=1 -c "$1"
}
[[ $(sql 'SELECT current_database()') == portfolio_demo ]]
[[ $(sql 'SELECT count(*) FROM properties') == 6 ]]
[[ $(sql 'SELECT count(*) FROM leases') == 8 ]]
[[ $(sql 'SELECT count(*) FROM rent_dues') -ge 50 ]]
receipt_count=$(sql 'SELECT count(*) FROM receipts')
[[ "$receipt_count" -ge 40 ]] || { echo "Expected at least 40 seeded receipt PDFs, got $receipt_count" >&2; exit 1; }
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


curl --noproxy '*' -fsS --max-time 30 "$base/" -o "$tmp/dashboard"
grep -q 'Démonstration · données fictives' "$tmp/dashboard"
grep -q 'Quittance à générer' "$tmp/dashboard"
grep -q 'Reçu à générer' "$tmp/dashboard"
grep -q 'Reçu à remettre' "$tmp/dashboard"
grep -q 'Périodes à confirmer' "$tmp/dashboard"
grep -q 'Trop-perçu' "$tmp/dashboard"
curl --noproxy '*' -fsS --max-time 30 "$base/properties?filter=vacant" -o "$tmp/vacant"
grep -q 'Le Belvédère' "$tmp/vacant"
curl --noproxy '*' -fsS --max-time 30 "$base/rent?month=&filter=partial" -o "$tmp/partial"
grep -q 'Maison Azur' "$tmp/partial"
curl --noproxy '*' -fsS --max-time 30 "$base/documents" -o "$tmp/documents"
grep -q 'Télécharger la quittance' "$tmp/documents"
curl --noproxy '*' -fsS --max-time 30 "$base/documents?document_type=receipt" -o "$tmp/receipts"
grep -q 'Reçus de paiement partiel' "$tmp/receipts"
grep -q 'Remplacé par la quittance' "$tmp/receipts"
grep -q 'Remise non renseignée (historique)' "$tmp/receipts"
# Newly issued current partial receipt is pending; imported archive rows are unknown.
[[ $(sql 'SELECT count(*) FROM receipt_requests WHERE delivered_on IS NULL') == 0 ]]
[[ $(sql 'SELECT count(*) FROM payment_receipt_deliveries WHERE delivered_on IS NULL') == 1 ]]
# A superseded historical partial receipt cannot become newly pending merely by
# saving consent. The fixture has no recorded handover; reject a blank attempt.
superseded=$(sql 'SELECT payment_id FROM payment_receipt_ledger WHERE receipt_issued AND final_receipt_issued')
[[ "$superseded" =~ ^[0-9]+$ ]]
superseded_revision=$(sql "SELECT concat(ledger.payment_id,':',ledger.due_id,':',coalesce(delivery.xmin::text,'-'),':',ledger.final_receipt_issued::text) FROM payment_receipt_ledger ledger LEFT JOIN payment_receipt_deliveries delivery USING(payment_id) WHERE ledger.payment_id=$superseded")
[[ $(curl --noproxy '*' -sS --max-time 30 -o "$tmp/rejected" -w '%{http_code}' \
  -H "Origin: $base" -d "delivery_revision=$superseded_revision&consent=yes&delivered_on=&channel=" "$base/payment-receipts/$superseded/delivery") == 400 ]]
grep -q 'remise réellement effectuée' "$tmp/rejected"
[[ $(sql 'SELECT count(*) FROM payment_receipt_deliveries WHERE delivered_on IS NULL') == 1 ]]

id=$(sql "SELECT id FROM properties WHERE label='Les Amandiers'")
curl --noproxy '*' -fsS --max-time 30 "$base/properties/$id/leases" -o "$tmp/leases"
grep -q 'Émilie Aurore' "$tmp/leases"
grep -q 'Alix Mirage' "$tmp/leases"
grep -q 'Terminé' "$tmp/leases"
id=$(sql 'SELECT due_id FROM receipts ORDER BY due_id LIMIT 1')
curl --noproxy '*' -fsS --max-time 30 "$base/receipts/$id" -o "$tmp/receipt.pdf"
[[ $(head -c 5 "$tmp/receipt.pdf") == '%PDF-' ]]
id=$(sql 'SELECT payment_id FROM payment_receipts ORDER BY payment_id LIMIT 1')
curl --noproxy '*' -fsS --max-time 30 "$base/payment-receipts/$id" -o "$tmp/partial-receipt.pdf"
[[ $(head -c 5 "$tmp/partial-receipt.pdf") == '%PDF-' ]]


echo 'Demo passed: realistic portfolio, historical and future leases, settlements, pending partial period and archived PDF receipts.'
