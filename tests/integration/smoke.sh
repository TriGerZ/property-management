#!/usr/bin/env bash
# Run against a fresh test database only, never on real data.
set -euo pipefail
base="${TEST_BASE_URL:?Set a disposable test URL}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
for _ in $(seq 1 40); do
  if curl -fsS "$base/readyz" >/dev/null 2>&1; then break; fi
  sleep 1
done
curl -fsS "$base/readyz" >/dev/null
post() {
  local expected="$1" route="$2" data="$3" actual
  actual="$(curl -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -d "$data" "$base$route")"
  if [[ "$actual" != "$expected" ]]; then
    printf 'Expected %s, got %s for %s\n' "$expected" "$actual" "$route" >&2
    cat "$tmp/response" >&2
    exit 1
  fi
}
post 303 /settings 'name=Bailleur+test&address=2+rue+Fictive&receipt_city=Ville+Fictive&phone=&email='
post 303 /properties 'id=0&label=Appartement+test&address=1+rue+Exemple&kind=Studio&rooms=1&surface=20&ownership=personal'
lease='id=0&property_id=1&tenant_name=Locataire+test&tenant_email=&kind=empty&charge_type=flat&due_day=31&deposit=900&rent=900&charges=100'
post 303 /leases "$lease&start_on=2024-01-15&end_on=2024-03-10"
post 400 /leases "$lease&start_on=2024-02-01&end_on="
for _ in 1 2; do
  curl -fsS "$base/rent" > "$tmp/rent"
  grep -q '29/02/2024' "$tmp/rent"
  [[ $(grep -o 'id="due-[0-9][0-9]*"' "$tmp/rent" | wc -l) -eq 1 ]]
  [[ $(grep -o 'action="/partial"' "$tmp/rent" | wc -l) -eq 2 ]]
done
partial='lease_id=1&start=2024-01-15&end=2024-01-31&due_on=2024-01-16&rent=450&charges=50'
post 303 /partial "$partial"
post 400 /partial "$partial"
post 303 /partial 'lease_id=1&start=2024-03-01&end=2024-03-10&due_on=2024-03-05&rent=300&charges=20'
post 400 /partial 'lease_id=1&start=2024-02-01&end=2024-02-29&due_on=2024-02-01&rent=300&charges=20'
post 303 /payments 'due_id=1&external_reference=TEST-001&received_on=2025-01-05&amount=900'
post 400 /receipts/1 ''
curl -fsS "$base/?month=2026-12" -o "$tmp/partial-dashboard.html"
grep -q 'Reçu à générer' "$tmp/partial-dashboard.html"
curl -fsS "$base/rent/1" -o "$tmp/partial-detail.html"
grep -q 'action="/payment-receipts/1"' "$tmp/partial-detail.html"
post 303 /payment-receipts/1 ''
curl -fsS "$base/payment-receipts/1" -o "$tmp/partial-receipt.pdf"
head -c 5 "$tmp/partial-receipt.pdf" | grep -q '^%PDF-'
post 303 /payment-receipts/1 ''
curl -fsS "$base/payment-receipts/1" -o "$tmp/partial-receipt-duplicate.pdf"
cmp "$tmp/partial-receipt.pdf" "$tmp/partial-receipt-duplicate.pdf"
curl -fsS "$base/" -o "$tmp/partial-dashboard-after.html"
if grep -q 'Reçu à générer' "$tmp/partial-dashboard-after.html"; then
  echo 'Issued partial receipt remains actionable' >&2
  exit 1
fi
post 409 /payments 'due_id=1&external_reference=TEST-001&received_on=2025-01-05&amount=900'
grep -q 'Cette référence de paiement existe déjà' "$tmp/response"
post 303 /payments 'due_id=1&external_reference=TEST-002&received_on=2025-01-06&amount=100'
# A rejected duplicate can consume an identity value. Read the actual final credit id.
curl -fsS "$base/rent/1" -o "$tmp/full-detail.html"
final_payment_id=$(grep -o 'id="payment-[0-9][0-9]*"' "$tmp/full-detail.html" | tail -n 1 | tr -cd '0-9')
[[ -n "$final_payment_id" ]]
post 400 "/payment-receipts/$final_payment_id" ''
post 303 /settings 'name=Bailleur+test&address=2+rue+Fictive&receipt_city=&phone=&email='
post 400 /receipts/1 ''
grep -q 'avant de générer la quittance' "$tmp/response"
post 303 /settings 'name=Bailleur+test&address=2+rue+Fictive&receipt_city=Ville+Fictive&phone=&email='
post 303 /receipts/1 ''
curl -fsS "$base/receipts/1" -o "$tmp/receipt.pdf"
head -c 5 "$tmp/receipt.pdf" | grep -q '^%PDF-'
post 303 /leases "id=1&property_id=1&tenant_name=Locataire+modifie&tenant_email=&kind=furnished&charge_type=provisions&due_day=1&deposit=900&rent=1000&charges=99&start_on=2024-01-15&end_on=2024-03-10"
post 303 /settings "name=Autre+nom&address=3+rue+Fictive&receipt_city=Autre+ville&phone=&email="
post 303 /receipts/1 ''
curl -fsS "$base/receipts/1" -o "$tmp/receipt2.pdf"
cmp "$tmp/receipt.pdf" "$tmp/receipt2.pdf"
post 303 /payment-receipts/1 ''
curl -fsS "$base/payment-receipts/1" -o "$tmp/partial-receipt-after-full.pdf"
cmp "$tmp/partial-receipt.pdf" "$tmp/partial-receipt-after-full.pdf"
post 400 "/payment-receipts/$final_payment_id" ''
post 404 /payment-receipts/999999 ''

post 409 /payments 'due_id=1&external_reference=TEST-002&received_on=2025-01-06&amount=100'
post 400 /payments 'due_id=1&external_reference=TEST-003&received_on=2025-01-07&amount=10'
post 404 /dues 'lease_id=1&period_start=2025-01-10&period_end=2025-01-25&due_on=2025-01-15&rent=100&charges=0'
[[ "$(curl -sS -o /dev/null -w '%{http_code}' -H 'Origin: https://untrusted.example' -d 'label=untrusted' "$base/properties")" == 403 ]]
curl -fsS "$base/documents" -o "$tmp/documents.html"
grep -q 'Appartement test' "$tmp/documents.html"
grep -q 'Télécharger PDF' "$tmp/documents.html"
# Archived document listing must identify the original printed recipient,
# even after the lease name (and issuer profile) have been edited.
[[ $(grep -o 'Locataire test' "$tmp/documents.html" | wc -l) -eq 2 ]]
if grep -q 'Locataire modifie' "$tmp/documents.html"; then
  echo 'Archived document recipient changed after lease edit' >&2
  exit 1
fi

grep -q 'Reçus de paiement partiel' "$tmp/documents.html"
grep -q 'Remplacé par la quittance' "$tmp/documents.html"
grep -q '/payment-receipts/1' "$tmp/documents.html"
# Navigation and real server-side filtering after the same persisted lifecycle.
curl -fsS "$base/?month=2024-02" -o "$tmp/dashboard.html"
grep -q 'Février 2024' "$tmp/dashboard.html"
grep -q 'id="tasks-heading"' "$tmp/dashboard.html"
grep -q '/rent?month=2024-02&amp;filter=received' "$tmp/dashboard.html"
curl -fsS "$base/rent?month=2024-02&filter=paid" -o "$tmp/filtered.html"
[[ $(grep -o 'id="due-[0-9][0-9]*"' "$tmp/filtered.html" | wc -l) -eq 1 ]]
grep -q 'Quittance PDF' "$tmp/filtered.html"
curl -fsS "$base/rent/1" -o "$tmp/detail.html"
grep -q 'TEST-001' "$tmp/detail.html"
grep -q 'TEST-002' "$tmp/detail.html"
grep -q 'Envoi non suivi' "$tmp/detail.html"
if grep -q 'action="/payments"' "$tmp/detail.html"; then
  echo 'Payment form shown on a settled due' >&2
  exit 1
fi
curl -fsS "$base/properties?filter=vacant" -o "$tmp/properties.html"
grep -q 'Appartement test' "$tmp/properties.html"
curl -fsS "$base/properties/1/overview" -o "$tmp/property.html"
grep -q 'Appartement test' "$tmp/property.html"
curl -fsS "$base/settings?saved" -o "$tmp/settings.html"
grep -q 'Coordonnées enregistrées' "$tmp/settings.html"
echo 'End-to-end flow passed: property, lease, rent due, payments, idempotent receipt, origin validation and navigation filters.'
