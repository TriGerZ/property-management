#!/usr/bin/env bash
# Regression: historical full and partial rent dues must not inherit a later charge mode.
set -euo pipefail
base="${TEST_BASE_URL:?Set a disposable test URL}"
token="${INTEGRATION_TEST_TOKEN:?Set the disposable integration token}"
db_container="${TEST_DB_CONTAINER:?Set the disposable database container}"
db_name="${TEST_DB_NAME:?Set the disposable database name}"
db_user="${TEST_DB_USER:?Set the disposable database user}"
[[ "$base" =~ ^http://(127\.0\.0\.1|localhost):[0-9]{1,5}$ ]] || { echo 'Expected a loopback test URL.' >&2; exit 1; }
[[ "$db_name" == property_management_test || "$db_name" == portfolio_demo ]] || { echo 'Unexpected database name.' >&2; exit 1; }
[[ "$(curl --noproxy '*' --connect-timeout 5 --max-time 30 --fail --silent --show-error -H "X-Integration-Test-Token: $token" "$base/integration-check")" == property-management:disposable-ready ]] || {
    echo 'Charge-history test requires the populated disposable integration stack.' >&2
    exit 1
}
command -v pdftotext >/dev/null || { echo 'Install Poppler (poppler-utils) to verify generated PDF text.' >&2; exit 1; }
sql() {
    docker exec -i "$db_container" sh /opt/pm/as-owner.sh psql -X -qAt -v ON_ERROR_STOP=1 -U "$db_user" -d "$db_name" -c "$1"
}
due_version() {
    sql "SELECT concat(d.id,':',d.xmin::text,':',coalesce((SELECT max(id) FROM payments p WHERE p.due_id=d.id),0),':',coalesce((SELECT max(id) FROM payment_changes c WHERE c.from_due=d.id OR c.due_id=d.id),0)) FROM rent_dues d WHERE d.id=$1"
}
[[ "$(sql 'SELECT current_database()')" == "$db_name" ]]
[[ "$(sql "SELECT count(*) FROM properties WHERE label='Charge history integration fixture'")" == 0 ]]
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
post() {
    local expected="$1" path="$2" data="$3" actual
    actual="$(curl --noproxy '*' --connect-timeout 5 --max-time 30 -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -d "$data" "$base$path")"
    if [[ "$actual" != "$expected" ]]; then
        printf 'Expected %s, got %s for %s\n' "$expected" "$actual" "$path" >&2
        cat "$tmp/response" >&2
        exit 1
    fi
}
download() {
    curl --noproxy '*' --connect-timeout 5 --max-time 30 -fsS "$base$1" -o "$2"
}
assert_absent() {
    if grep -Fq "$1" "$2"; then
        printf 'Unexpected charge mode in %s: %s\n' "$2" "$1" >&2
        exit 1
    fi
}
post 303 /properties 'id=0&label=Charge+history+integration+fixture&address=2+rue+Fictive&kind=Studio&rooms=1&surface=30&ownership=personal'
property_id="$(sql "SELECT id FROM properties WHERE label='Charge history integration fixture'")"
[[ "$property_id" =~ ^[0-9]+$ ]]
lease="property_id=$property_id&tenant_name=Charge+History&tenant_email=&kind=furnished&due_day=5&deposit=900&start_on=2024-01-15&end_on=2024-03-10"
post 303 /leases "id=0&charge_type=flat&rent=900&charges=100&$lease&tracking_mode=start"
lease_id="$(sql "SELECT id FROM leases WHERE property_id=$property_id")"
[[ "$lease_id" =~ ^[0-9]+$ ]]
full_due="$(sql "SELECT id FROM rent_dues WHERE lease_id=$lease_id AND period_start='2024-02-01'")"
[[ "$full_due" =~ ^[0-9]+$ ]]
# Leave the first incomplete period unconfirmed under the original flat mode.
[[ "$(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$lease_id AND period_start='2024-01-15' AND partial")" == 1 ]]
[[ "$(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$lease_id AND charge_type='flat'")" == 1 ]]

# Simulate an unissued pre-migration historical due. Its true charge mode is unknown.
legacy_due="$(sql "INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents)
    VALUES($lease_id,'2024-03-01','2024-03-10','2024-03-05',30000,2000) RETURNING id")"
[[ "$legacy_due" =~ ^[0-9]+$ ]]
post 303 /leases "id=$lease_id&lease_version=$(sql "SELECT xmin::text FROM leases WHERE id=$lease_id")&confirm_old_terms=yes&charge_type=provisions&rent=1000&charges=200&$lease"
[[ "$(sql "SELECT charge_type FROM leases WHERE id=$lease_id")" == provisions ]]
# An incomplete period may be confirmed after the lease terms have changed.
# Require the operator's explicit historical selection; never inherit the new mode.
partial="lease_id=$lease_id&start=2024-01-15&end=2024-01-31&due_on=2024-01-16&rent=450&charges=50"
post 422 /partial "$partial"
post 400 /partial "$partial&charge_type="
post 400 /partial "$partial&charge_type=invalid"
[[ "$(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$lease_id AND period_start='2024-01-15'")" == 0 ]]
post 303 /partial "$partial&charge_type=flat"
partial_due="$(sql "SELECT id FROM rent_dues WHERE lease_id=$lease_id AND period_start='2024-01-15'")"
[[ "$partial_due" =~ ^[0-9]+$ ]]
[[ "$(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$lease_id AND charge_type='flat'")" == 2 ]]
[[ "$(sql "SELECT charge_type || ':' || rent_cents || ':' || charges_cents FROM rent_dues WHERE id=$full_due")" == flat:90000:10000 ]]
[[ "$(sql "SELECT charge_type || ':' || rent_cents || ':' || charges_cents FROM rent_dues WHERE id=$partial_due")" == flat:45000:5000 ]]
[[ "$(sql "SELECT charge_type IS NULL FROM rent_dues WHERE id=$legacy_due")" == t ]]

# The fictional fixture explicitly establishes the historical party identities.
sql "UPDATE rent_dues SET identity_confirmed=true WHERE lease_id=$lease_id"
# Issue new documents after editing both charge mode and monthly amounts.
post 303 /payments "due_id=$full_due&due_version=$(due_version "$full_due")&external_reference=CHARGE-HISTORY-FULL&received_on=2024-02-05&amount=1000"
post 303 "/receipts/$full_due" ''
download "/receipts/$full_due" "$tmp/full.pdf"
pdftotext -layout "$tmp/full.pdf" "$tmp/full.txt"
grep -Fq 'Forfait de charges : 100,00 €' "$tmp/full.txt"
grep -Fq 'Loyer hors charges : 900,00 €' "$tmp/full.txt"
assert_absent 'Provision pour charges' "$tmp/full.txt"

post 303 /payments "due_id=$partial_due&due_version=$(due_version "$partial_due")&external_reference=CHARGE-HISTORY-PARTIAL&received_on=2024-01-16&amount=200"
partial_payment="$(sql "SELECT id FROM payments WHERE external_reference='CHARGE-HISTORY-PARTIAL'")"
[[ "$partial_payment" =~ ^[0-9]+$ ]]
post 303 "/payment-receipts/$partial_payment" ''
download "/payment-receipts/$partial_payment" "$tmp/partial.pdf"
pdftotext -layout "$tmp/partial.pdf" "$tmp/partial.txt"
grep -Fq 'Forfait de charges : 50,00 €' "$tmp/partial.txt"
grep -Fq 'Loyer hors charges dû : 450,00 €' "$tmp/partial.txt"
grep -Fq 'Ce versement reçu : 200,00 €' "$tmp/partial.txt"
assert_absent 'Provision pour charges' "$tmp/partial.txt"

download "/rent/$legacy_due" "$tmp/legacy.html"
grep -Fq 'Mode des charges non historisé' "$tmp/legacy.html"
post 303 /payments "due_id=$legacy_due&due_version=$(due_version "$legacy_due")&external_reference=CHARGE-HISTORY-LEGACY&received_on=2024-03-05&amount=320"
post 303 "/receipts/$legacy_due" ''
download "/receipts/$legacy_due" "$tmp/legacy.pdf"
pdftotext -layout "$tmp/legacy.pdf" "$tmp/legacy.txt"
grep -Eq '^[[:space:]]*Charges : 20,00 €[[:space:]]*$' "$tmp/legacy.txt"
assert_absent 'Provision pour charges' "$tmp/legacy.txt"
assert_absent 'Forfait de charges' "$tmp/legacy.txt"

# Historical PDF bytes (even those with unknown legacy mode) are immutable.
post 303 /leases "id=$lease_id&lease_version=$(sql "SELECT xmin::text FROM leases WHERE id=$lease_id")&confirm_old_terms=yes&charge_type=flat&rent=1200&charges=300&$lease"
for due in "$full_due" "$legacy_due"; do
    post 303 "/receipts/$due" ''
done
post 303 "/payment-receipts/$partial_payment" ''
download "/receipts/$full_due" "$tmp/full-again.pdf"
download "/receipts/$legacy_due" "$tmp/legacy-again.pdf"
download "/payment-receipts/$partial_payment" "$tmp/partial-again.pdf"
cmp "$tmp/full.pdf" "$tmp/full-again.pdf"
cmp "$tmp/legacy.pdf" "$tmp/legacy-again.pdf"
cmp "$tmp/partial.pdf" "$tmp/partial-again.pdf"
echo 'Historical charge snapshots preserved for full and partial receipts; unknown legacy mode remained generic.'
