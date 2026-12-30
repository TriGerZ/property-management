#!/usr/bin/env bash
# Exécuter uniquement sur une base de test vierge, jamais sur les données réelles.
set -euo pipefail
base="${TEST_BASE_URL:-http://127.0.0.1:8080}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
for attempt in $(seq 1 40); do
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
post 303 /properties 'label=Appartement+test&address=1+rue+Exemple&landlord_name=Bailleur+test&ownership=personal'
post 303 /leases 'property_id=1&tenant_name=Locataire+test&bank_reference=TEST-LOYER&start_on=2025-01-01&rent=900&charges=100'
post 303 /dues 'lease_id=1&period_start=2025-01-01&period_end=2025-01-31&due_on=2025-01-05&rent=900&charges=100'
post 303 /payments 'due_id=1&external_reference=TEST-001&received_on=2025-01-05&amount=900'
post 400 /receipts/1 ''
post 409 /payments 'due_id=1&external_reference=TEST-001&received_on=2025-01-05&amount=900'
post 303 /payments 'due_id=1&external_reference=TEST-002&received_on=2025-01-06&amount=100'
post 303 /receipts/1 ''
curl -fsS "$base/receipts/1" -o "$tmp/receipt.pdf"
head -c 5 "$tmp/receipt.pdf" | grep -q '^%PDF-'
post 303 /receipts/1 ''
curl -fsS "$base/receipts/1" -o "$tmp/receipt2.pdf"
cmp "$tmp/receipt.pdf" "$tmp/receipt2.pdf"
post 400 /payments 'due_id=1&external_reference=TEST-003&received_on=2025-01-07&amount=10'
post 400 /dues 'lease_id=1&period_start=2025-01-10&period_end=2025-01-25&due_on=2025-01-15&rent=100&charges=0'
[[ "$(curl -sS -o /dev/null -w '%{http_code}' -H 'Origin: https://untrusted.example' -d 'label=untrusted' "$base/properties")" == 403 ]]
curl -fsS "$base/" -o "$tmp/dashboard.html"
grep -q 'Appartement test' "$tmp/dashboard.html"
grep -q 'Télécharger PDF' "$tmp/dashboard.html"
echo 'Parcours complet validé : propriété, bail, échéance, paiements, quittance idempotente et contrôle d’origine.'
