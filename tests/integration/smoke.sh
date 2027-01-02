#!/usr/bin/env bash
# Run against a fresh test database only, never on real data.
set -Eeuo pipefail
trap 'printf "Smoke assertion failed at line %s\n" "$LINENO" >&2' ERR
base="${TEST_BASE_URL:?Set a disposable test URL}"
token="${INTEGRATION_TEST_TOKEN:?Set the disposable stack integration token}"
db_container="${TEST_DB_CONTAINER:?Set the disposable PostgreSQL container}"
db_name="${TEST_DB_NAME:?Set the disposable database name}"
db_user="${TEST_DB_USER:?Set the disposable database user}"
[[ "$base" =~ ^http://(127\.0\.0\.1|localhost):[1-9][0-9]{0,4}$ ]] || { echo 'Refusing a non-loopback test URL.' >&2; exit 1; }
[[ "$token" =~ ^[0-9a-f]{64}$ ]] || { echo 'A fresh 32-byte hexadecimal integration token is required.' >&2; exit 1; }
case "$db_name:$db_user" in
  property_management_test:property_manager|portfolio_demo:property_manager) ;;
  *) echo 'Refusing an unrecognized test database/user.' >&2; exit 1 ;;
esac

tmp="$(mktemp -d)"
lock_name="integration-lock-$$-$RANDOM"
lock_pid=''
lock_fd=''
request() {
  curl --noproxy '*' --connect-timeout 5 --max-time 30 "$@"
}
# Reuse one autocommit session for sequential reads. Duplicate the pipe
# descriptors so command substitutions can use them too.
psql_cmd=(docker exec -i "$db_container" sh /opt/pm/as-owner.sh psql -X -qAt -U "$db_user" -d "$db_name" -v ON_ERROR_STOP=1)
coproc reader { exec "${psql_cmd[@]}" -v AUTOCOMMIT=on; }
reader_pid=$!
read_end="read-end-$(openssl rand -hex 16)"
exec {sql_in}>&"${reader[1]}" {sql_out}<&"${reader[0]}"
sql() {
  local line
  # Preserve psql -c transaction boundaries for writes and compound commands.
  if [[ $1 != SELECT\ * || $1 == *';'* || $1 == *\\* ]]; then
    "${psql_cmd[@]}" -c "$1" </dev/null
    return
  fi
  printf '%s;\n\\echo %s\n' "$1" "$read_end" >&"$sql_in" || return 1
  while IFS= read -r -t 30 line <&"$sql_out"; do
    if [[ $line == "$read_end" ]]; then return 0; fi
    printf '%s\n' "$line"
  done
  echo 'PostgreSQL read session failed or timed out.' >&2
  return 1
}
release_lock() {
  if [[ -n "$lock_pid" ]]; then
    printf 'ROLLBACK;\n\\q\n' >&"$lock_fd"
    exec {lock_fd}>&-
    wait "$lock_pid"
    lock_pid=''
  fi
}
cleanup() {
  release_lock || true
  if [[ -n "$reader_pid" ]]; then kill "$reader_pid" 2>/dev/null || true; fi
  wait || true
  rm -rf "$tmp"
}
trap cleanup EXIT

# Never mutate until the HTTP server and PostgreSQL independently confirm the
# disposable test stack and its fresh state. The random token is never logged.
for _ in $(seq 1 40); do
  if request -fsS "$base/readyz" >/dev/null 2>&1; then break; fi
  sleep 1
done
[[ $(request -fsS -H "X-Integration-Test-Token: $token" "$base/integration-check") == property-management:disposable-empty ]] || {
  echo 'Refusing to run: the server did not confirm an empty disposable test database.' >&2
  exit 1
}
[[ $(sql 'SELECT current_database()') == "$db_name" ]]
[[ $(sql 'SELECT NOT (EXISTS (SELECT FROM landlord) OR EXISTS (SELECT FROM properties) OR EXISTS (SELECT FROM leases) OR EXISTS (SELECT FROM rent_dues) OR EXISTS (SELECT FROM payments) OR EXISTS (SELECT FROM receipts) OR EXISTS (SELECT FROM payment_receipts))') == t ]] || {
  echo 'Refusing to run against a nonempty test database.' >&2
  exit 1
}
[[ $(sql 'SELECT count(*) FROM pg_sequences WHERE schemaname=current_schema() AND last_value IS NOT NULL') == 0 ]] || {
  echo 'Refusing to run against previously used identity sequences.' >&2
  exit 1
}
[[ $(request -sS -o /dev/null -w '%{http_code}' "$base/integration-check") == 404 ]]
[[ $(request -sS -o /dev/null -w '%{http_code}' -H 'X-Integration-Test-Token: invalid' "$base/integration-check") == 404 ]]

lease_version_data() {
  local route="$1" data="$2" key
  if [[ "$route" == /leases && "$data" =~ (^|\&)id=([1-9][0-9]*)($|\&) && "$data" != *lease_version=* ]]; then
    key=${BASH_REMATCH[2]}
    data+="&lease_version=$(sql "SELECT xmin::text FROM leases WHERE id=$key")"
  fi
  printf '%s' "$data"
}
payment_version_data() {
  local route="$1" data="$2" key
  if [[ "$route" == /payments && "$data" =~ (^|\&)due_id=([0-9]+)($|\&) && "$data" != *due_version=* ]]; then
    key=${BASH_REMATCH[2]}
    data+="&due_version=$(due_version "$key")"
  fi
  printf '%s' "$data"
}
form_version() {
  request -fsS "$base$1" | sed -n "s/.*name=\"$2\" value=\"\([^\"]*\)\".*/\1/p"
}
property_profile_version_data() {
  local route="$1" data="$2" key observed
  if [[ "$route" == /settings && "$data" != *profile_version=* ]]; then
    observed=$(form_version /settings profile_version)
    [[ -n "$observed" ]]
    data+="&profile_version=$observed"
  elif [[ "$route" == /properties && "$data" =~ (^|\&)id=([1-9][0-9]*)($|\&) && "$data" != *property_version=* ]]; then
    key=${BASH_REMATCH[2]}
    observed=$(form_version "/properties/$key/edit" property_version)
    [[ -n "$observed" ]]
    data+="&property_version=$observed"
  fi
  printf '%s' "$data"
}
post() {
  local expected="$1" route="$2" data="$3" actual
  data=$(property_profile_version_data "$route" "$data")
  data=$(lease_version_data "$route" "$data")
  data=$(payment_version_data "$route" "$data")
  actual="$(request -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -d "$data" "$base$route")"
  if [[ "$actual" != "$expected" ]]; then
    printf 'Expected %s, got %s for %s\n' "$expected" "$actual" "$route" >&2
    cat "$tmp/response" >&2
    exit 1
  fi
}
get() {
  local expected="$1" route="$2" actual
  actual="$(request -sS -o "$tmp/response" -w '%{http_code}' "$base$route")"
  if [[ "$actual" != "$expected" ]]; then
    printf 'Expected %s, got %s for %s\n' "$expected" "$actual" "$route" >&2
    exit 1
  fi
}
post_review() {
  local expected="$1" route="$2" data="$3" observed
  get 200 "$route"
  observed=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
  [[ -n "$observed" ]]
  post "$expected" "$route" "$data&charge_context=$observed"
}
request_revision() {
  sql "SELECT request_revision FROM receipt_request_state WHERE due_id=$1"
}
post_request() {
  local expected="$1" due="$2" data="$3"
  post "$expected" "/rent/$due/request" "$data&request_revision=$(request_revision "$due")"
}
partial_delivery_revision() {
  sql "SELECT concat(ledger.payment_id,':',ledger.due_id,':',coalesce(delivery.xmin::text,'-'),':',ledger.final_receipt_issued::text) FROM payment_receipt_ledger ledger LEFT JOIN payment_receipt_deliveries delivery USING(payment_id) WHERE ledger.payment_id=$1"
}
post_partial_delivery() {
  local expected="$1" payment="$2" data="$3"
  post "$expected" "/payment-receipts/$payment/delivery" "$data&delivery_revision=$(partial_delivery_revision "$payment")"
}
due_version() {
  sql "SELECT concat(d.id,':',d.xmin::text,':',coalesce((SELECT max(id) FROM payments p WHERE p.due_id=d.id),0),':',coalesce((SELECT max(id) FROM payment_changes c WHERE c.from_due=d.id OR c.due_id=d.id),0)) FROM rent_dues d WHERE d.id=$1"
}

bank_target() {
  transfer_target "$1"
}
transfer_target() {
  printf '%s:%s' "$(due_version "$1")" "$(sql "SELECT expected-paid FROM rent_ledger WHERE id=$1")"
}

wait_for_sql() {
  local expected="$1" query="$2"
  for _ in $(seq 1 100); do
    if [[ $(sql "$query") == "$expected" ]]; then return 0; fi
    sleep 0.1
  done
  echo 'Timed out waiting for the intended database lock state.' >&2
  return 1
}
# Hold a row lock from a separate session, then launch both real HTTP requests.
# pg_stat_activity confirms both are queued before release, so these are not
# merely two fast sequential requests or timing-based sleeps.
start_lock() {
  local statement="$1" fifo="$tmp/lock-input"
  rm -f "$fifo"
  mkfifo "$fifo"
  docker exec -i -e PGAPPNAME="$lock_name" "$db_container" sh /opt/pm/as-owner.sh psql -X -qAt -U "$db_user" -d "$db_name" -v ON_ERROR_STOP=1 <"$fifo" >"$tmp/lock-output" 2>&1 &
  lock_pid=$!
  exec {lock_fd}>"$fifo"
  printf 'BEGIN;\n%s;\n' "$statement" >&"$lock_fd"
  wait_for_sql 1 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND application_name='$lock_name' AND state='idle in transaction' AND (query LIKE 'SELECT id FROM % FOR UPDATE%' OR query LIKE 'LOCK TABLE landlord IN SHARE MODE%' OR query LIKE 'LOCK TABLE receipt_requests IN ACCESS EXCLUSIVE MODE%' OR query LIKE 'SELECT singleton FROM landlord%FOR UPDATE%')"
}
race() {
  local lock="$1" first_route="$2" first_data="$3" second_route="$4" second_data="$5" first_pid second_pid
  first_data=$(lease_version_data "$first_route" "$first_data")
  second_data=$(lease_version_data "$second_route" "$second_data")
  first_data=$(payment_version_data "$first_route" "$first_data")
  second_data=$(payment_version_data "$second_route" "$second_data")
  start_lock "$lock"
  request -sS -o "$tmp/race-first-body" -w '%{http_code}' -H "Origin: $base" -d "$first_data" "$base$first_route" >"$tmp/race-first-status" &
  first_pid=$!
  request -sS -o "$tmp/race-second-body" -w '%{http_code}' -H "Origin: $base" -d "$second_data" "$base$second_route" >"$tmp/race-second-status" &
  second_pid=$!
  wait_for_sql 2 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock'"
  release_lock
  wait "$first_pid"
  wait "$second_pid"
  race_first=$(cat "$tmp/race-first-status")
  race_second=$(cat "$tmp/race-second-status")
}
expect_race_pair() {
  local expected="$1" actual
  actual=$(printf '%s\n' "$race_first" "$race_second" | sort | paste -sd ',' -)
  if [[ "$actual" != "$expected" ]]; then
    printf 'Expected concurrent HTTP statuses %s; got %s.\n' "$expected" "$actual" >&2
    return 1
  fi
}
assert_absent() {
  if grep -Fq "$1" "$2"; then
    printf 'Unexpected occurrence of %s in %s\n' "$1" "$2" >&2
    return 1
  fi
}
# Generation returns an HTML detail page, never the PDF endpoint.
issue_document() {
  local route="$1" target="$2" actual
  actual="$(request -sS -o "$tmp/response" -w '%{http_code} %{redirect_url}' -H "Origin: $base" -d '' "$base$route")"
  [[ "$actual" == "303 $base$target" ]]
  get 200 "${target%%#*}"
  grep -Fq "href=\"$route\"" "$tmp/response"
  assert_absent "action=\"$route\"" "$tmp/response"
}
initial_a=$(form_version /settings profile_version)
initial_b=$(form_version /settings profile_version)
[[ "$initial_a" == new && "$initial_b" == new ]]
# A missing or malformed observation cannot masquerade as an initial save.
[[ $(request -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -d 'name=Ignored&address=Ignored&phone=&email=' "$base/settings") == 400 ]]
post 400 /settings 'name=Ignored&address=Ignored&phone=&email=&profile_version=bad'
[[ $(sql 'SELECT count(*) FROM landlord') == 0 ]]
race 'LOCK TABLE landlord IN SHARE MODE' /settings "name=Premier+A&address=Adresse+A&phone=&email=&profile_version=$initial_a" /settings "name=Premier+B&address=Adresse+B&phone=&email=&profile_version=$initial_b"
expect_race_pair '303,400'
[[ $(sql 'SELECT count(*) FROM landlord') == 1 ]]
initial_saved=$(sql "SELECT name||'|'||address FROM landlord")
[[ "$initial_saved" == 'Premier A|Adresse A' || "$initial_saved" == 'Premier B|Adresse B' ]]
post 303 /settings 'name=Bailleur+test&address=2+rue+Fictive&receipt_city=Ville+Fictive&phone=&email='
[[ $(request -fsS -H "X-Integration-Test-Token: $token" "$base/integration-check") == property-management:disposable-ready ]]
post 303 /properties 'id=0&label=Appartement+test&address=1+rue+Exemple&kind=Studio&rooms=1&surface=20&ownership=personal'
lease='id=0&property_id=1&tenant_name=Locataire+test&tenant_email=&kind=empty&qualifying_share=yes&charge_type=flat&due_day=31&deposit=900&rent=900&charges=100'
lease_period="$lease&start_on=2024-01-15&end_on=2024-03-10&tracking_mode=start"
# Invalid terms must fail before any lease or due is created.
post 400 /leases "${lease_period/qualifying_share=yes/qualifying_share=}"
grep -Fq 'Forfait interdit' "$tmp/response"
post 400 /leases "${lease_period/deposit=900/deposit=900.01}"
grep -Fq 'Dépôt excessif' "$tmp/response"
post 400 /leases "$lease_period&advance_months=3"
post 400 /leases "$lease_period&signed_on=2025-01-01&energy_class=G"
grep -Fq 'Classe DPE incompatible' "$tmp/response"
post 400 /leases "$lease&archived=yes&start_on=2024-01-15&end_on="
[[ $(sql 'SELECT count(*) FROM leases') == 0 ]]
race 'SELECT id FROM properties WHERE id=1 FOR UPDATE' /leases "$lease_period" /leases "$lease_period"
expect_race_pair '303,400'
[[ $(sql 'SELECT count(*) FROM leases WHERE property_id=1') == 1 ]]
get 200 /leases/1/review
grep -Fq 'Forfait : aucune régularisation ultérieure' "$tmp/response"
post 400 /leases/1/review 'revision=0&remote=yes'
grep -Fq 'Conditions du bail modifiées ou entrées en vigueur' "$tmp/response"
post_review 400 /leases/1/review 'revision=0&actual=10'
post_review 303 /leases/1/review 'revision=0&area=8.99&height=220&volume=19.99&lessor=company&term=36&renewal=2028-01-01&grade=F&built=1948&gas=no&electric=yes&electric_on=2000-01-01&risks=yes&noise=no&remote=yes&water=yes&days=22&repair=wear&access=no&trouble=yes&notice=yes&leaving=yes&same=yes&received=900&deductions=1&proof_DeductionProof=yes'
post_review 400 /leases/1/review 'revision=0&days=1'
get 200 /leases/1/review
grep -Fq 'Dimensions insuffisantes' "$tmp/response"
grep -Fq '72 mois' "$tmp/response"
grep -Fq 'DPE incompatible' "$tmp/response"
grep -Fq 'Éligibilité énergétique à vérifier' "$tmp/response"
grep -Fq 'Plomb : rapport remis manquant' "$tmp/response"
grep -Fq 'Électricité : rapport remis manquant' "$tmp/response"
grep -Fq 'Risques : rapport remis manquant' "$tmp/response"
grep -Fq 'Notice du congé pour vente ou reprise' "$tmp/response"
grep -Fq 'Transmettre les consommations chaque mois' "$tmp/response"
grep -Fq 'Transmettre la facture et la qualité' "$tmp/response"
grep -Fq 'Plus de 21 jours' "$tmp/response"
grep -Fq 'Ne pas entrer sans accord' "$tmp/response"
grep -Fq 'Informer le locataire des troubles' "$tmp/response"
grep -Fq 'Solde ou délai à vérifier' "$tmp/response"
grep -Fq '899,00 €' "$tmp/response"
post 400 /leases "$lease&start_on=2024-02-01&end_on="
grep -Fq 'id="lease-error"' "$tmp/response"
grep -Fq 'du 15/01/2024 au 10/03/2024' "$tmp/response"
grep -Fq 'name="start_on" value="2024-02-01"' "$tmp/response"
grep -Fq 'value="Locataire test"' "$tmp/response"
grep -Fq 'data-max="2024-01-14"' "$tmp/response"
grep -Fq 'data-min="2024-03-11"' "$tmp/response"
post 400 /leases "$lease&start_on=2024-03-10&end_on=2024-03-10"
grep -Fq 'id="lease-error"' "$tmp/response"
[[ $(sql 'SELECT count(*) FROM leases WHERE property_id=1') == 1 ]]
get 200 '/properties/1/lease?edit=1'
grep -Fq 'Toutes les dates' "$tmp/response"

for _ in 1 2; do
  request -fsS "$base/rent?month=" > "$tmp/rent"
  grep -q '29/02/2024' "$tmp/rent"
  [[ $(grep -o 'id="due-[0-9][0-9]*"' "$tmp/rent" | wc -l) -eq 1 ]]
  [[ $(grep -o 'action="/partial"' "$tmp/rent" | wc -l) -eq 2 ]]
done
partial='lease_id=1&start=2024-01-15&end=2024-01-31&due_on=2024-01-16&rent=450&charges=50&charge_type=flat'
[[ $(request -sS -D "$tmp/partial-headers" -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -d "$partial" "$base/partial") == 303 ]]
confirmed_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=1 AND period_start='2024-01-15'")
grep -Fiq "location: /rent/$confirmed_due?saved=partial&from=property&month=2024-01" "$tmp/partial-headers"
get 200 "/rent/$confirmed_due?saved=partial"
grep -Fq 'Période confirmée' "$tmp/response"
post 400 /partial "$partial"
post 303 /partial 'lease_id=1&start=2024-03-01&end=2024-03-10&due_on=2024-03-05&rent=300&charges=20&charge_type=flat'
post 400 /partial 'lease_id=1&start=2024-02-01&end=2024-02-29&due_on=2024-02-01&rent=300&charges=20&charge_type=flat'
[[ $(sql 'SELECT identity_confirmed FROM rent_dues WHERE id=1') == f ]]
post 303 /rent/1/identity 'ownership=personal&tenant_name=Locataire+test&tenant_address=1+rue+Exemple&rental_address=1+rue+Exemple&owner_name=Bailleur+test&owner_address=2+rue+Fictive'
first_credit='due_id=1&external_reference=TEST-001&received_on=2025-01-05&amount=900'
race 'SELECT id FROM rent_dues WHERE id=1 FOR UPDATE' /payments "$first_credit" /payments "$first_credit"
expect_race_pair '303,409'
[[ $(sql "SELECT count(*) || ':' || sum(amount_cents) FROM payments WHERE due_id=1") == 1:90000 ]]
[[ $(sql "SELECT count(*) FROM payments WHERE external_reference='TEST-001'") == 1 ]]
post 400 /receipts/1 ''
today=$(sql 'SELECT current_date')
post_request 303 1 "requested_on=$today&consent=no&delivered_on=&channel="
get 200 /rent/1
grep -q 'règlement intégral en attente' "$tmp/response"
request -fsS "$base/?month=2026-12" -o "$tmp/partial-dashboard.html"
grep -q 'Reçu à générer' "$tmp/partial-dashboard.html"
request -fsS "$base/rent/1" -o "$tmp/partial-detail.html"
grep -Fq 'action="/payment-receipts/1?version=' "$tmp/partial-detail.html"
race 'SELECT id FROM rent_dues WHERE id=1 FOR UPDATE' /payment-receipts/1 '' /payment-receipts/1 ''
expect_race_pair '303,303'
[[ $(sql 'SELECT count(*) FROM payment_receipts WHERE payment_id=1') == 1 ]]
[[ $(sql 'SELECT delivered_on IS NULL FROM payment_receipt_deliveries WHERE payment_id=1') == t ]]
request -fsS "$base/payment-receipts/1" -o "$tmp/partial-receipt.pdf"
head -c 5 "$tmp/partial-receipt.pdf" | grep -q '^%PDF-'
issue_document /payment-receipts/1 "/rent/1#payment-1"
request -fsS "$base/payment-receipts/1" -o "$tmp/partial-receipt-duplicate.pdf"
cmp "$tmp/partial-receipt.pdf" "$tmp/partial-receipt-duplicate.pdf"
request -fsS "$base/" -o "$tmp/partial-dashboard-after.html"
if grep -q 'Reçu à générer' "$tmp/partial-dashboard-after.html"; then
  echo 'Issued partial receipt remains actionable' >&2
  exit 1
fi
# The generated PDF remains actionable for delivery across reporting periods.
grep -q 'Reçu à remettre' "$tmp/partial-dashboard-after.html"
get 200 '/?month=2020-01'
grep -q 'Reçu à remettre' "$tmp/response"
today=$(sql 'SELECT current_date')
partial_delivery="delivered_on=$today&channel=email&signed=yes"
# Missing, wrong, and obsolete observations cannot record a declaration.
post 400 /payment-receipts/1/delivery "$partial_delivery&consent=yes"
post_partial_delivery 400 1 "$partial_delivery&consent=no"
post_partial_delivery 400 1 "${partial_delivery/signed=yes/signed=}&consent=yes"
partial_initial=$(partial_delivery_revision 1)
get 200 /rent/1
grep -Fq 'name="delivery_revision" value="'"$partial_initial"'"' "$tmp/response"
post_partial_delivery 303 1 'consent=no&delivered_on=&channel='
[[ $(partial_delivery_revision 1) != "$partial_initial" ]]
post 400 /payment-receipts/1/delivery "delivery_revision=$partial_initial&consent=yes&delivered_on=&channel="
post_partial_delivery 303 1 'consent=yes&delivered_on=&channel='
partial_old_consent=$(partial_delivery_revision 1)
post_partial_delivery 303 1 'consent=no&delivered_on=&channel='
post 400 /payment-receipts/1/delivery "delivery_revision=$partial_old_consent&consent=yes&delivered_on=&channel="
post 400 /payment-receipts/1/delivery "delivery_revision=$partial_old_consent&$partial_delivery&consent=yes"
grep -Fq 'Le suivi de la remise du reçu a changé.' "$tmp/response"
[[ $(sql "SELECT NOT email_agreed AND delivered_on IS NULL FROM payment_receipt_deliveries WHERE payment_id=1") == t ]]
# Even returning to the earlier consent value (ABA) cannot revive the old form.
post_partial_delivery 303 1 'consent=yes&delivered_on=&channel='
post 400 /payment-receipts/1/delivery "delivery_revision=$partial_old_consent&$partial_delivery&consent=yes"
partial_fresh=$(partial_delivery_revision 1)
race 'SELECT id FROM rent_dues WHERE id=1 FOR UPDATE' /payment-receipts/1/delivery "delivery_revision=$partial_fresh&$partial_delivery&consent=yes" /payment-receipts/1/delivery "delivery_revision=$partial_fresh&$partial_delivery&consent=yes"
expect_race_pair '303,400'
post_partial_delivery 400 1 "$partial_delivery&consent=yes"
[[ $(sql "SELECT count(*) FROM payment_receipt_deliveries WHERE payment_id=1 AND signed_confirmed AND channel='email' AND email_agreed") == 1 ]]
get 200 '/?month=2020-01'
if grep -q 'Reçu à remettre' "$tmp/response"; then
  echo 'Delivered partial receipt remains in actions' >&2
  exit 1
fi
post 409 /payments 'due_id=1&external_reference=TEST-001&received_on=2025-01-05&amount=900'
grep -q 'Cette référence de paiement existe déjà' "$tmp/response"
post 303 /payments 'due_id=1&external_reference=TEST-002&received_on=2025-01-06&amount=100'
# A rejected duplicate can consume an identity value. Read the actual final credit id.
request -fsS "$base/rent/1" -o "$tmp/full-detail.html"
final_payment_id=$(grep -o 'id="payment-[0-9][0-9]*"' "$tmp/full-detail.html" | tail -n 1 | tr -cd '0-9')
[[ -n "$final_payment_id" ]]
post 400 "/payment-receipts/$final_payment_id" ''
post 303 /settings 'name=Bailleur+test&address=2+rue+Fictive&receipt_city=&phone=&email='
post 400 /receipts/1 ''
grep -q 'avant de générer la quittance' "$tmp/response"
post 303 /settings 'name=Bailleur+test&address=2+rue+Fictive&receipt_city=Ville+Fictive&phone=&email='
today=$(sql 'SELECT current_date')
delivery="requested_on=$today&delivered_on=$today&channel=email&signed=yes"
post_request 400 1 "$delivery&consent=yes"
post_request 303 1 "requested_on=$today&consent=no&delivered_on=&channel="
race 'SELECT id FROM rent_dues WHERE id=1 FOR UPDATE' /receipts/1 '' /receipts/1 ''
expect_race_pair '303,303'
[[ $(sql 'SELECT count(*) FROM receipts WHERE due_id=1') == 1 ]]
[[ $(sql 'SELECT delivered_on IS NULL FROM receipt_requests WHERE due_id=1') == t ]]
get 200 '/?month=2020-01'
grep -Fq 'Quittance à remettre' "$tmp/response"
post_request 400 1 "$delivery&consent=no"
post_request 400 1 "${delivery/signed=yes/signed=}&consent=yes"
post_request 303 1 "${delivery/requested_on=$today/requested_on=}&consent=yes"
post_request 400 1 "$delivery&consent=yes"
get 200 /rent/1
grep -Fq 'par courriel avec accord' "$tmp/response"
[[ $(sql 'SELECT count(*) FROM receipt_requests WHERE due_id=1 AND requested_on IS NOT NULL AND signed_confirmed') == 1 ]]
request -fsS "$base/receipts/1" -o "$tmp/receipt.pdf"
head -c 5 "$tmp/receipt.pdf" | grep -q '^%PDF-'
post 303 /leases "id=1&confirm_old_terms=yes&property_id=1&tenant_name=Locataire+modifie&tenant_email=&kind=furnished&charge_type=provisions&due_day=1&deposit=900&rent=1000&charges=99&start_on=2024-01-15&end_on=2024-03-10"
revision=$(sql 'SELECT max(id) FROM lease_reviews WHERE lease_id=1')
get 200 /leases/1/review
charge_context=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
# A descriptive amendment recorded after the last day due cannot turn the
# historical forfait into provisions or introduce an annual reconciliation.
post 400 /leases/1/review "revision=$revision&charge_context=$charge_context&paid=100&actual=99.99&statement=2028-01-31"
post 303 /leases/1/review "revision=$revision&charge_context=$charge_context&remote=yes"
get 200 /leases/1/review
grep -Fq 'Forfait : aucune régularisation ultérieure' "$tmp/response"
assert_absent 'À rembourser : 0,01 €' "$tmp/response"
grep -Fq "Inventaire d’entrée signé" "$tmp/response"
grep -Fq 'Literie et couverture ou couette' "$tmp/response"
[[ $(sql 'SELECT count(*) FROM lease_reviews WHERE lease_id=1') == 2 ]]
post 303 /settings "name=Autre+nom&address=3+rue+Fictive&receipt_city=Autre+ville&phone=&email="
issue_document /receipts/1 "/rent/1#receipt-action"
request -fsS "$base/receipts/1" -o "$tmp/receipt2.pdf"
cmp "$tmp/receipt.pdf" "$tmp/receipt2.pdf"
issue_document /payment-receipts/1 "/rent/1#payment-1"
request -fsS "$base/payment-receipts/1" -o "$tmp/partial-receipt-after-full.pdf"
cmp "$tmp/partial-receipt.pdf" "$tmp/partial-receipt-after-full.pdf"
post 400 "/payment-receipts/$final_payment_id" ''
post 404 /payment-receipts/999999 ''

post 409 /payments 'due_id=1&external_reference=TEST-002&received_on=2025-01-06&amount=100'
post 400 /payments 'due_id=1&external_reference=TEST-003&received_on=2025-01-07&amount=10'
post 404 /dues 'lease_id=1&period_start=2025-01-10&period_end=2025-01-25&due_on=2025-01-15&rent=100&charges=0'
[[ "$(request -sS -o /dev/null -w '%{http_code}' -H 'Origin: https://untrusted.example' -d 'label=untrusted' "$base/properties")" == 403 ]]
request -fsS "$base/documents" -o "$tmp/documents.html"
grep -q 'Appartement test' "$tmp/documents.html"
grep -q 'Télécharger la quittance' "$tmp/documents.html"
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
request -fsS "$base/?month=2024-02" -o "$tmp/dashboard.html"
grep -q 'Février 2024' "$tmp/dashboard.html"
grep -q 'id="tasks-heading"' "$tmp/dashboard.html"
grep -q '/rent?month=2024-02&amp;filter=received' "$tmp/dashboard.html"
request -fsS "$base/rent?month=2024-02&filter=paid" -o "$tmp/filtered.html"
[[ $(grep -o 'id="due-[0-9][0-9]*"' "$tmp/filtered.html" | wc -l) -eq 1 ]]
grep -q 'Télécharger la quittance' "$tmp/filtered.html"
request -fsS "$base/rent/1" -o "$tmp/detail.html"
grep -q 'TEST-001' "$tmp/detail.html"
grep -q 'TEST-002' "$tmp/detail.html"
grep -q 'Envoyée' "$tmp/detail.html"
if grep -q 'action="/payments"' "$tmp/detail.html"; then
  echo 'Payment form shown on a settled due' >&2
  exit 1
fi
request -fsS "$base/properties?filter=vacant" -o "$tmp/properties.html"
grep -q 'Appartement test' "$tmp/properties.html"
request -fsS "$base/properties/1/overview" -o "$tmp/property.html"
grep -q 'Appartement test' "$tmp/property.html"
request -fsS "$base/settings?saved" -o "$tmp/settings.html"
grep -q 'Coordonnées enregistrées' "$tmp/settings.html"
# Exercise isolation using a second populated property and newly created dues.
post 303 /properties 'id=0&label=Cross-property+control&address=2+rue+Exemple&kind=Studio&rooms=1&surface=30&ownership=personal'
other_id=$(sql "SELECT id FROM properties WHERE label='Cross-property control'")
[[ "$other_id" =~ ^[1-9][0-9]*$ ]]
other_lease="id=0&property_id=$other_id&tenant_name=Second+tenant&tenant_email=&kind=empty&qualifying_share=yes&charge_type=flat&due_day=1&deposit=900&rent=900&charges=100&start_on=2024-01-01&end_on=2024-02-29"
# Explicitly track these known past periods for the payment races.
post 303 /leases "${other_lease/qualifying_share=yes/archived=yes}&tracking_start_on=2024-01-01"
sql "UPDATE rent_dues SET identity_confirmed=true WHERE lease_id IN (SELECT id FROM leases WHERE property_id<>1)"
jan=$(sql "SELECT id FROM rent_ledger WHERE property_id=$other_id AND period_start='2024-01-01'")
feb=$(sql "SELECT id FROM rent_ledger WHERE property_id=$other_id AND period_start='2024-02-01'")
[[ "$jan" =~ ^[1-9][0-9]*$ && "$feb" =~ ^[1-9][0-9]*$ ]]
post 303 /payments "due_id=$jan&external_reference=TEST-RACE-JAN-1&received_on=2024-01-05&amount=600"
# These fresh fixture IDs belong to different sequences: the payment number
# also names an unrelated due. A partial receipt must resolve the allocation,
# lock the correct due, archive by payment ID and redirect to the actual due.
jan_payment=$(sql "SELECT id FROM payments WHERE external_reference='TEST-RACE-JAN-1'")
[[ "$jan_payment" != "$jan" ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE id=$jan_payment AND id<>$jan") == 1 ]]
[[ $(sql "SELECT due_id FROM allocated_payments WHERE id=$jan_payment") == "$jan" ]]
control_snapshot=$(sql "SELECT md5(to_jsonb(d)::text) FROM rent_dues d WHERE id=$jan_payment")
post 400 "/receipts/$jan" ''
# Both requests must queue on the actual due row, not the unrelated row
# that happens to have the same number as this payment.
race "SELECT id FROM rent_dues WHERE id=$jan FOR UPDATE" "/payment-receipts/$jan_payment" '' "/payment-receipts/$jan_payment" ''
expect_race_pair '303,303'
issue_document "/payment-receipts/$jan_payment" "/rent/$jan#payment-$jan_payment"
[[ $(sql "SELECT count(*) FROM payment_receipts r JOIN allocated_payments a ON a.id=r.payment_id WHERE a.due_id=$jan AND r.payment_id=$jan_payment AND r.paid_at_issue=60000 AND r.tenant_name_at_issue='Second tenant'") == 1 ]]
[[ $(sql "SELECT count(*) FROM payment_receipt_deliveries WHERE payment_id=$jan_payment AND delivered_on IS NULL") == 1 ]]
[[ $(sql "SELECT md5(to_jsonb(d)::text) FROM rent_dues d WHERE id=$jan_payment") == "$control_snapshot" ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$jan_payment") == 0 ]]
[[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$jan_payment") == 0 ]]
request -fsS "$base/payment-receipts/$jan_payment" -o "$tmp/jan-partial.pdf"
issue_document "/payment-receipts/$jan_payment" "/rent/$jan#payment-$jan_payment"
request -fsS "$base/payment-receipts/$jan_payment" -o "$tmp/jan-partial-retry.pdf"
cmp "$tmp/jan-partial.pdf" "$tmp/jan-partial-retry.pdf"
# Whether issuance or the last credit wins the lock, the accounting result
# must settle exactly and any generated PDF must be tied to that full payment.
race "SELECT id FROM rent_dues WHERE id=$jan FOR UPDATE" /payments "due_id=$jan&external_reference=TEST-RACE-JAN-2&received_on=2024-01-06&amount=400" "/receipts/$jan" ''
[[ "$race_first" == 303 && ( "$race_second" == 303 || "$race_second" == 400 ) ]]
[[ $(sql "SELECT count(*) || ':' || sum(amount_cents) FROM payments WHERE due_id=$jan") == 2:100000 ]]
if [[ "$race_second" == 303 ]]; then
  [[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$jan") == 1 ]]
else
  [[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$jan") == 0 ]]
fi
issue_document "/receipts/$jan" "/rent/$jan#receipt-action"
[[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$jan") == 1 ]]
request -fsS "$base/receipts/$jan" -o "$tmp/jan.pdf"
issue_document "/receipts/$jan" "/rent/$jan#receipt-action"
request -fsS "$base/receipts/$jan" -o "$tmp/jan-retry.pdf"
cmp "$tmp/jan.pdf" "$tmp/jan-retry.pdf"
issue_document "/payment-receipts/$jan_payment" "/rent/$jan#payment-$jan_payment"
request -fsS "$base/payment-receipts/$jan_payment" -o "$tmp/jan-partial-after-full.pdf"
cmp "$tmp/jan-partial.pdf" "$tmp/jan-partial-after-full.pdf"
[[ $(sql "SELECT count(*) FROM payment_receipts WHERE payment_id=$jan_payment") == 1 ]]
[[ $(sql "SELECT count(*) FROM payment_receipt_deliveries WHERE payment_id=$jan_payment AND delivered_on IS NULL") == 1 ]]
[[ $(sql "SELECT md5(to_jsonb(d)::text) FROM rent_dues d WHERE id=$jan_payment") == "$control_snapshot" ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$jan_payment") == 0 ]]
[[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$jan_payment") == 0 ]]
# No fabricated request when a new full receipt is voluntarily delivered.
[[ $(sql "SELECT count(*) FROM receipt_requests WHERE due_id=$jan AND requested_on IS NULL AND delivered_on IS NULL") == 1 ]]
get 200 '/?month=2020-01'
grep -Fq 'Quittance à remettre · Cross-property control' "$tmp/response"
post_request 303 "$jan" "consent=no&delivered_on=$today&channel=paper&signed=yes"
[[ $(sql "SELECT count(*) FROM receipt_requests WHERE due_id=$jan AND requested_on IS NULL AND delivered_on IS NOT NULL AND signed_confirmed") == 1 ]]
get 200 '/?month=2020-01'
assert_absent 'Quittance à remettre · Cross-property control' "$tmp/response"

# On a settled due, a racing excess payment cannot coexist with an issued
# receipt. The first request may win either way, but only one can succeed.
post 303 /payments "due_id=$feb&external_reference=TEST-RACE-FEB-1&received_on=2024-02-05&amount=1000"
race "SELECT id FROM rent_dues WHERE id=$feb FOR UPDATE" "/receipts/$feb" '' /payments "due_id=$feb&external_reference=TEST-RACE-FEB-2&received_on=2024-02-06&amount=10"
expect_race_pair '303,400'
if [[ "$race_first" == 303 ]]; then
  [[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$feb") == 1 ]]
  [[ $(sql "SELECT count(*) || ':' || sum(amount_cents) FROM payments WHERE due_id=$feb") == 1:100000 ]]
  request -fsS "$base/receipts/$feb" -o "$tmp/feb.pdf"
  issue_document "/receipts/$feb" "/rent/$feb#receipt-action"
  request -fsS "$base/receipts/$feb" -o "$tmp/feb-retry.pdf"
  cmp "$tmp/feb.pdf" "$tmp/feb-retry.pdf"
else
  [[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$feb") == 0 ]]
  [[ $(sql "SELECT count(*) || ':' || sum(amount_cents) FROM payments WHERE due_id=$feb") == 2:101000 ]]
  get 404 "/receipts/$feb"
fi

request -fsS "$base/properties/1/rent?month=2024-02" -o "$tmp/first-rent.html"
grep -Fq 'id="due-1"' "$tmp/first-rent.html"
assert_absent "id=\"due-$feb\"" "$tmp/first-rent.html"
assert_absent 'Cross-property control' "$tmp/first-rent.html"
request -fsS "$base/properties/$other_id/rent?month=2024-02" -o "$tmp/second-rent.html"
grep -Fq "id=\"due-$feb\"" "$tmp/second-rent.html"
assert_absent 'id="due-1"' "$tmp/second-rent.html"
assert_absent 'Appartement test' "$tmp/second-rent.html"
request -fsS "$base/properties/1/documents" -o "$tmp/first-documents.html"
grep -Fq 'href="/receipts/1"' "$tmp/first-documents.html"
grep -Fq 'href="/payment-receipts/1"' "$tmp/first-documents.html"
assert_absent "href=\"/receipts/$jan\"" "$tmp/first-documents.html"
request -fsS "$base/properties/$other_id/documents" -o "$tmp/second-documents.html"
grep -Fq "href=\"/receipts/$jan\"" "$tmp/second-documents.html"
assert_absent 'href="/receipts/1"' "$tmp/second-documents.html"
assert_absent 'href="/payment-receipts/1"' "$tmp/second-documents.html"
request -fsS "$base/properties/$other_id/leases" -o "$tmp/second-leases.html"
grep -Fq 'Second tenant' "$tmp/second-leases.html"
assert_absent 'Locataire modifie' "$tmp/second-leases.html"
other_lease_id=$(sql "SELECT id FROM leases WHERE property_id=$other_id AND start_on='2024-01-01'")
# An archived incompatible lease may be corrected, but cannot be reopened unchanged.
archived_edit="${other_lease/id=0/id=$other_lease_id}"
archived_edit="${archived_edit/qualifying_share=yes/qualifying_share=}"
post 303 /leases "$archived_edit"
post 400 /leases "${archived_edit/end_on=2024-02-29/end_on=}"
grep -Fq 'Forfait interdit' "$tmp/response"
get 200 "/leases/$other_lease_id/review"
grep -Fq 'Forfait interdit' "$tmp/response"
get 404 "/properties/1/lease?edit=$other_lease_id"
this_month=$(sql "SELECT date_trunc('month',current_date)::date")
post 303 /leases "id=0&signed_on=2026-10-01&energy_class=D&advance_months=1&property_id=$other_id&tenant_name=Current+tenant&tenant_email=&kind=empty&qualifying_share=yes&charge_type=flat&due_day=1&deposit=900&rent=900&charges=100&start_on=$this_month&end_on="
current_id=$(sql "SELECT id FROM leases WHERE property_id=$other_id AND end_on IS NULL")
get 200 "/leases/$current_id/review"
grep -Fq 'Modèle de bail nu du 1er octobre 2026' "$tmp/response"
# An implicit current-month tracking start is a fixed boundary. Correcting
# an earlier contract start must not silently add unknown prior rents.
previous_month=$(sql "SELECT (date_trunc('month',current_date)-interval '1 month')::date")
post 303 /leases "id=$current_id&signed_on=2026-10-01&energy_class=D&advance_months=1&property_id=$other_id&tenant_name=Current+tenant&tenant_email=&kind=empty&qualifying_share=yes&charge_type=flat&due_day=1&deposit=900&rent=900&charges=100&start_on=$previous_month&end_on="
get 200 "/properties/$other_id/rent"
[[ $(sql "SELECT tracking_start_on FROM leases WHERE id=$current_id") == "$this_month" ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$current_id") == 1 ]]
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$current_id") == 0 ]]

request -fsS "$base/properties?filter=occupied" -o "$tmp/occupied.html"
grep -Fq 'Cross-property control' "$tmp/occupied.html"
assert_absent 'Appartement test' "$tmp/occupied.html"
request -fsS "$base/properties?filter=vacant" -o "$tmp/vacant.html"
grep -Fq 'Appartement test' "$tmp/vacant.html"
assert_absent 'Cross-property control' "$tmp/vacant.html"

# Invalid requests and origin/host checks must not change any business rows.
fingerprint() {
  sql "SELECT md5(concat_ws('|',
    (SELECT jsonb_agg(to_jsonb(t) ORDER BY singleton)::text FROM landlord t),
    (SELECT jsonb_agg(to_jsonb(t) ORDER BY id)::text FROM properties t),
    (SELECT jsonb_agg(to_jsonb(t) ORDER BY id)::text FROM leases t),
    (SELECT jsonb_agg(to_jsonb(t) ORDER BY id)::text FROM rent_dues t),
    (SELECT jsonb_agg(to_jsonb(t) ORDER BY id)::text FROM payments t),
    (SELECT jsonb_agg(to_jsonb(t) ORDER BY due_id)::text FROM receipts t),
    (SELECT jsonb_agg(to_jsonb(t) ORDER BY payment_id)::text FROM payment_receipts t)))"
}
before=$(fingerprint)
future=$(sql 'SELECT current_date+1')
post 400 /settings 'name=&address=Ignored&receipt_city=Ignored&phone=&email='
post 400 /properties 'id=0&label=&address=Ignored&kind=Studio&rooms=1&surface=20&ownership=personal'
post 400 /leases "$lease&start_on=2024-03-10&end_on=2024-03-01"
post 400 /partial 'lease_id=1&start=2024-01-15&end=2024-01-31&due_on=2024-01-16&rent=0&charges=0&charge_type=flat'
post 400 /payments "due_id=$jan&external_reference=TEST-FUTURE&received_on=$future&amount=20"
post 400 /payments "due_id=$jan&external_reference=TEST-NEGATIVE&received_on=2024-01-05&amount=-20"
post 404 /payments 'due_id=999999&external_reference=TEST-NOT-FOUND&received_on=2024-01-05&amount=20'
post 404 /receipts/999999 ''
get 404 /properties/999999/overview
get 404 /properties/1/not-a-section
get 404 /rent/999999
get 404 /receipts/999999
get 404 /payment-receipts/999999
get 400 '/rent?month=2024-13'
[[ $(request -sS -o /dev/null -w '%{http_code}' -H 'Host: untrusted.example' "$base/") == 403 ]]
[[ $(request -sS -o /dev/null -w '%{http_code}' -d 'name=Ignored&address=Ignored&receipt_city=Ignored&phone=&email=' "$base/settings") == 403 ]]
[[ $(request -sS -o /dev/null -w '%{http_code}' -H 'Origin: https://untrusted.example' -d 'name=Ignored&address=Ignored&receipt_city=Ignored&phone=&email=' "$base/settings") == 403 ]]
[[ $(fingerprint) == "$before" ]]

get 200 /livez
get 200 /readyz
request -fsS -D "$tmp/pdf-headers" "$base/receipts/1" -o "$tmp/original-pdf.pdf"
cmp "$tmp/receipt.pdf" "$tmp/original-pdf.pdf"
for header in 'content-type: application/pdf' 'content-disposition: attachment; filename=quittance-1.pdf' 'cache-control: no-store' 'x-content-type-options: nosniff' 'x-frame-options: DENY' 'content-security-policy:'; do
  grep -Fiq "$header" "$tmp/pdf-headers"
done
[[ $(request -fsS -H "X-Integration-Test-Token: $token" "$base/integration-check") == property-management:disposable-ready ]]
echo 'End-to-end flow passed: isolated data, concurrent writes, exact settlement, immutable PDFs, origin and host validation, scoped navigation, and rejected writes.'

# Gaps, corrections and identity snapshots share the same disposable database.
post 303 /properties 'id=0&label=History&address=Historical+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
prop=$(sql "SELECT id FROM properties WHERE label='History'")
terms="property_id=$prop&tenant_name=Original+tenant&tenant_email=&tenant_postal_address=Postal+address&kind=empty&qualifying_share=yes&advance_months=1&signed_on=2024-01-01&energy_class=D&charge_type=flat&due_day=1&deposit=900&rent=900&charges=100"
post 303 /leases "id=0&$terms&start_on=2024-01-15&end_on=2024-04-30&tracking_mode=start"
lid=$(sql "SELECT id FROM leases WHERE property_id=$prop")
post 303 /partial "lease_id=$lid&start=2024-01-15&end=2024-01-31&due_on=2024-01-16&rent=450&charges=50&charge_type=flat"
post 400 /leases "id=$lid&$terms&start_on=2024-01-01&end_on=2024-04-30"
post 303 /leases "id=$lid&$terms&start_on=2024-01-01&end_on=2024-04-30&confirm_old_terms=yes"
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$lid AND period_start='2024-01-01' AND period_end='2024-01-14' AND partial") == 1 ]]
post 303 /partial "lease_id=$lid&start=2024-01-01&end=2024-01-14&due_on=2024-01-01&rent=420&charges=40&charge_type=flat"
apr=$(sql "SELECT id FROM rent_dues WHERE lease_id=$lid AND period_start='2024-04-01'")
edit="id=$lid&$terms&start_on=2024-01-01&end_on=2024-04-15"
post 200 /leases "$edit"
grep -Fq '15 jours sur 30' "$tmp/response"
grep -Fq 'Forfait de charges' "$tmp/response"
grep -Fq 'name="qualifying_share" value="yes"' "$tmp/response"
grep -Fq 'name="advance_months" value="1"' "$tmp/response"
grep -Fq 'name="signed_on" value="2024-01-01"' "$tmp/response"
grep -Fq 'name="energy_class" value="D"' "$tmp/response"
exit_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$exit_key" ]]
review_version=$(sed -n 's/.*name="lease_version" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$review_version" ]]
confirm="$edit&lease_version=$review_version&retire_unpaid=true&exit_key=$exit_key&final_deadline=2024-04-01&final_charges=5000"
post 400 /leases "$confirm&final_rent=1"
[[ $(sql "SELECT end_on FROM leases WHERE id=$lid") == 2024-04-30 ]]
[[ $(sql "SELECT expected FROM rent_ledger WHERE id=$apr") == 100000 ]]
post 400 /leases "${confirm/rent=900/rent=950}&final_rent=45000"
# The proposed closure retires/replaces an unpaid period before term validation.
# Rejecting an undated amendment rolls every financial change back atomically.
[[ $(sql "SELECT count(*) FROM rent_dues WHERE id=$apr AND cancelled_at IS NULL AND rent_cents=90000") == 1 ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$lid AND period_start='2024-04-01'") == 1 ]]
[[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$lid") == 0 ]]
[[ $(sql "SELECT end_on FROM leases WHERE id=$lid") == 2024-04-30 ]]
post 303 /leases "$confirm&final_rent=45000"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$lid AND period_start='2024-04-01' AND period_end='2024-04-15' AND rent_cents=45000 AND charges_cents=5000 AND charge_type='flat' AND cancelled_at IS NULL") == 1 ]]
get 404 "/rent/$apr"
post 404 /payments "due_id=$apr&external_reference=RETIRED&amount=1&received_on=2024-04-01"
post 400 /partial "lease_id=$lid&start=2024-04-01&end=2024-04-15&due_on=2024-04-01&rent=450&charges=50&charge_type=flat"
sql "UPDATE rent_dues SET identity_confirmed=true WHERE lease_id=$lid AND cancelled_at IS NULL"
src=$(sql "SELECT id FROM rent_dues WHERE lease_id=$lid AND period_start='2024-02-01'")
dst=$(sql "SELECT id FROM rent_dues WHERE lease_id=$lid AND period_start='2024-03-01'")
credit="due_id=$src&external_reference=FIX-001&amount=1040&received_on=2024-02-03"
post 303 /payments "$credit"
pid=$(sql "SELECT id FROM payments WHERE external_reference='FIX-001'")
change="/payments/$pid/corrections"
post 400 /leases "id=$lid&$terms&start_on=2024-01-01&end_on=2024-02-12&retire_unpaid=true"
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE id=$dst") == 1 ]]
post 400 "$change" "due_id=$src&revision=0&kind=refund&amount=41&refund_on=2025-01-02&reason=Excess"
move="due_id=$src&revision=0&kind=transfer&source_version=$(due_version "$src")&target=$(transfer_target "$dst")&reason=Wrong+month"
race "SELECT id FROM rent_dues WHERE id=$src FOR UPDATE" "$change" "$move" "$change" "$move"
expect_race_pair '303,400'
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$src") == 0 ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$dst") == 104000 ]]
revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$pid")
post 400 "$change" "due_id=$dst&revision=$revision&kind=refund&amount=40&reason=Missing+date"
post 400 "$change" "due_id=$dst&revision=$revision&kind=refund&amount=40&refund_on=2024-02-02&reason=Before+credit"
post 303 "$change" "due_id=$dst&revision=$revision&kind=refund&amount=40&refund_on=2025-01-02&reason=Confirmed+repayment"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$dst") == 100000 ]]
[[ $(sql "SELECT amount_cents FROM payments WHERE id=$pid") == 104000 ]]
[[ $(sql "SELECT refund_on::text || chr(124) || refund_cents::text || chr(124) || received_on::text FROM payment_changes WHERE payment_id=$pid AND kind='refund'") == "2025-01-02|4000|2024-02-03" ]]
[[ $(sql "SELECT received_on FROM payments WHERE id=$pid") == 2024-02-03 ]]
get 200 "/rent/$dst"
grep -Fq "Date réelle du remboursement : 02/01/2025" "$tmp/response"
refunded_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$pid")
post 400 "$change" "due_id=$dst&revision=$refunded_revision&kind=unmatch&source_version=$(due_version "$dst")&reason=Would+detach+refund"
post 400 "$change" "due_id=$dst&revision=$refunded_revision&kind=reverse&reason=Would+erase+refund"
post 400 "$change" "due_id=$dst&revision=$refunded_revision&kind=correct&amount=0.01&received_on=2024-02-04&reason=Would+contradict+refund"
post 400 "$change" "due_id=$dst&revision=$refunded_revision&kind=transfer&source_version=$(due_version "$dst")&target=$(transfer_target "$src")&reason=Would+move+refund"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$dst") == 100000 ]]
get 200 "/rent/$dst"
grep -Fq "Un remboursement est déjà enregistré" "$tmp/response"
assert_absent 'name="kind" value="reverse"' "$tmp/response"
post 303 "/receipts/$dst" ''
post 400 "$change" "due_id=$dst&revision=0&kind=reverse&reason=Locked"
post 303 /payments "due_id=$src&external_reference=FIX-002&amount=100&received_on=2024-02-03"
bad=$(sql "SELECT id FROM payments WHERE external_reference='FIX-002'")
post 303 "/payments/$bad/corrections" "due_id=$src&revision=0&kind=reverse&reason=Wrong+reference"
post 400 "/payments/$bad/corrections" "due_id=$src&revision=0&kind=reverse&reason=Replay"
post 409 /payments "due_id=$src&external_reference=FIX-002&amount=100&received_on=2024-02-03"
post 303 /payments "due_id=$src&external_reference=FIX-003&amount=500&received_on=2024-02-03"
part=$(sql "SELECT id FROM payments WHERE external_reference='FIX-003'")
post 303 "/payments/$part/corrections" "due_id=$src&revision=0&kind=correct&amount=600&received_on=2024-02-04&reason=Bank+statement"
post 303 "/payment-receipts/$part" ''
part_pre_final=$(partial_delivery_revision "$part")
[[ $(sql "SELECT paid_at_issue FROM payment_receipts WHERE payment_id=$part") == 60000 ]]
post 400 /payments "due_id=$src&external_reference=FIX-BACKDATED&amount=400&received_on=2024-02-03"
[[ $(sql "SELECT count(*) FROM payments WHERE external_reference='FIX-BACKDATED'") == 0 ]]
revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$part")
post 400 "/payments/$part/corrections" "due_id=$src&revision=$revision&kind=reverse&reason=Locked"
post 303 /leases "${edit/Original+tenant/Changed+tenant}"
post 303 /settings 'name=New+profile&address=Changed+address&receipt_city=Ville+Fictive&phone=&email='
post 303 /properties "id=$prop&label=History&address=New+flat&kind=Studio&rooms=1&surface=30&ownership=sci&use_profile=false&landlord_name=New+SCI&landlord_address=New+office"
post 303 /payments "due_id=$src&external_reference=FIX-004&amount=400&received_on=2024-02-04"
post 303 "/receipts/$src" ''
get 200 "/receipts/$src"
pdftotext -layout "$tmp/response" "$tmp/historical.txt"
grep -Fq 'Original tenant' "$tmp/historical.txt"
grep -Fq 'Postal address' "$tmp/historical.txt"
grep -Fq 'Historical flat' "$tmp/historical.txt"
grep -Fq 'Autre nom' "$tmp/historical.txt"
[[ $(sql "SELECT ownership FROM rent_dues WHERE id=$src") == personal ]]
echo 'Ledger corrections, protected balances, historical identities and partial intervals passed.'

# A new SCI due cannot receive a personal credit even on the same property.
post 400 /properties "id=$prop&label=History&address=New+flat&kind=Studio&rooms=1&surface=30&ownership=sci&use_profile=true"
post 303 /leases "id=0&$terms&start_on=2024-05-01&end_on=2024-05-31&tracking_mode=start"
sci=$(sql "SELECT id FROM rent_ledger WHERE property_id=$prop AND period_start='2024-05-01'")
personal=$(sql "SELECT id FROM rent_ledger WHERE property_id=$prop AND period_start='2024-04-01'")
post 303 /payments "due_id=$personal&external_reference=SEPARATE&amount=100&received_on=2024-04-01"
credit_id=$(sql "SELECT id FROM payments WHERE external_reference='SEPARATE'")
post 400 "/payments/$credit_id/corrections" "due_id=$personal&revision=0&kind=transfer&source_version=$(due_version "$personal")&target=$(transfer_target "$sci")&reason=Cross-owner"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$sci") == 0 ]]

# Simulate an unverified pre-upgrade identity and confirm it exactly once.
sql "UPDATE rent_dues SET identity_confirmed=false WHERE id=$personal"
post 400 "/payment-receipts/$credit_id" ''
get 200 "/rent/$personal"
grep -Fq 'Vérifier les coordonnées historiques' "$tmp/response"
identity='ownership=personal&tenant_name=Historical+tenant&tenant_address=Test&rental_address=Flat&owner_name=Owner&owner_address=Office'
post 303 "/rent/$personal/identity" "$identity"
post 400 "/rent/$personal/identity" "$identity"
post 303 "/payment-receipts/$credit_id" ''
[[ $(sql "SELECT tenant_name_at_issue FROM payment_receipts WHERE payment_id=$credit_id") == 'Historical tenant' ]]
# An imported partial PDF may have no tracking row. First declaration creates
# one and invalidates the historical no-row observation even if no consent is recorded.
sql "DELETE FROM payment_receipt_deliveries WHERE payment_id=$credit_id"
legacy_partial_revision=$(partial_delivery_revision "$credit_id")
[[ "$legacy_partial_revision" == *:-:false ]]
get 200 "/rent/$personal"
grep -Fq 'name="delivery_revision" value="'"$legacy_partial_revision"'"' "$tmp/response"
legacy_partial_data="delivery_revision=$legacy_partial_revision&consent=no&delivered_on=&channel="
race "SELECT id FROM rent_dues WHERE id=$personal FOR UPDATE" "/payment-receipts/$credit_id/delivery" "$legacy_partial_data" "/payment-receipts/$credit_id/delivery" "$legacy_partial_data"
expect_race_pair '303,400'
post 400 "/payment-receipts/$credit_id/delivery" "delivery_revision=$legacy_partial_revision&$partial_delivery&consent=yes"
[[ $(sql "SELECT NOT email_agreed AND delivered_on IS NULL FROM payment_receipt_deliveries WHERE payment_id=$credit_id") == t ]]

# An issued period is immutable even when a lease closure is requested.
# An earlier tab may not attest a handover after final issuance changed the action.
post 400 "/payment-receipts/$part/delivery" "delivery_revision=$part_pre_final&consent=no&delivered_on=$today&channel=paper&signed=yes"
grep -Fq 'Le suivi de la remise du reçu a changé.' "$tmp/response"
post_partial_delivery 303 "$part" "consent=no&delivered_on=$today&channel=paper&signed=yes"
get 200 "/receipts/$src"
cp "$tmp/response" "$tmp/pre-exit.pdf"
post 400 /leases "id=$lid&$terms&start_on=2024-01-01&end_on=2024-02-15"
grep -Fq "href=\"/rent/$src\"" "$tmp/response"
grep -Fq 'Enregistrer la fin et laisser à régulariser' "$tmp/response"
protected_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$protected_key" ]]
# A normal unpaid confirmation cannot accept a protected review.
post 400 /leases "id=$lid&$terms&start_on=2024-01-01&end_on=2024-02-15&retire_unpaid=true&exit_key=$protected_key"
[[ $(sql "SELECT end_on FROM leases WHERE id=$lid") == 2024-04-15 ]]
get 200 "/receipts/$src"
cmp "$tmp/pre-exit.pdf" "$tmp/response"
[[ $(sql "SELECT end_on FROM leases WHERE id=$lid") == 2024-04-15 ]]

# Explicitly record the last day owed; the protected historical amount stays
# visible but is no longer actionable as a current claim.
old_totals=$(sql "SELECT expected||'|'||paid FROM rent_ledger WHERE id=$src")
protected_exit="id=$lid&$terms&start_on=2024-01-01&end_on=2024-02-15&departure_on=2024-02-10&keys_returned_on=2024-02-12"
post 400 /leases "$protected_exit"
protected_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 303 /leases "$protected_exit&confirm_reconciliation=true&exit_key=$protected_key"
[[ $(sql "SELECT end_on||'|'||departure_on||'|'||keys_returned_on FROM leases WHERE id=$lid") == '2024-02-15|2024-02-10|2024-02-12' ]]
[[ $(sql "SELECT reconciliation_required FROM rent_ledger WHERE id=$src") == t ]]
[[ $(sql "SELECT expected||'|'||paid FROM rent_ledger WHERE id=$src") == "$old_totals" ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$lid AND period_start='2024-02-01' AND period_end='2024-02-15'") == 0 ]]
post 400 /leases "$protected_exit&confirm_reconciliation=true&exit_key=$protected_key"
get 200 "/receipts/$src"
cmp "$tmp/pre-exit.pdf" "$tmp/response"
post 400 /payments "due_id=$src&external_reference=HELD-NEW&amount=1&received_on=2024-02-05"
post 400 "/receipts/$src" ''
get 200 "/rent/$src"
grep -Fq 'Régularisation nécessaire' "$tmp/response"
grep -Fq 'Remise signée le' "$tmp/response"
grep -Fq 'sur papier' "$tmp/response"
assert_absent "action=\"/payment-receipts/$part/delivery\"" "$tmp/response"
assert_absent 'id="payment-form"' "$tmp/response"
get 200 "/rent?month=&filter=reconciliation"
grep -Eq "href=\"/rent/${src}[?][^\"]*#reconciliation\"" "$tmp/response"
post 400 "/rent/$src/reconciliation" 'resolved_on=9999-12-31&note=Future'
post 400 "/rent/$src/reconciliation" 'resolved_on=2024-02-11&note=Before+keys'
grep -Fq 'id="form-error"' "$tmp/response"
grep -Fq 'value="2024-02-11"' "$tmp/response"
grep -Fq 'value="Before keys"' "$tmp/response"
assert_absent 'id="payment-form"' "$tmp/response"
post 303 "/rent/$src/reconciliation" 'resolved_on=2024-02-20&note=External+signed+account+R-001'
post 400 /leases "${protected_exit/keys_returned_on=2024-02-12/keys_returned_on=2024-02-14}"
[[ $(sql "SELECT keys_returned_on FROM leases WHERE id=$lid") == 2024-02-12 ]]
post 400 "/rent/$src/reconciliation" 'resolved_on=2024-02-21&note=Replay'
grep -Fq 'id="form-error"' "$tmp/response"
assert_absent 'name="resolved_on"' "$tmp/response"
assert_absent 'value="Replay"' "$tmp/response"
[[ $(sql "SELECT reconciliation_resolved_on||'|'||reconciliation_note FROM rent_dues WHERE id=$src") == '2024-02-20|External signed account R-001' ]]
[[ $(sql "SELECT expected||'|'||paid FROM rent_ledger WHERE id=$src") == "$old_totals" ]]
post 400 /payments "due_id=$src&external_reference=HELD-RESOLVED&amount=1&received_on=2024-02-05"
get 200 "/rent?month=&filter=reconciliation"
assert_absent "id=\"due-$src\"" "$tmp/response"
get 200 "/rent/$src"
grep -Fq 'Régularisation enregistrée hors application' "$tmp/response"
get 200 "/receipts/$src"
cmp "$tmp/pre-exit.pdf" "$tmp/response"
post 400 /leases "id=0&$terms&start_on=2024-02-15&end_on=2024-02-29&tracking_mode=start"
post 303 /leases "id=0&$terms&start_on=2024-02-16&end_on=2024-02-29&tracking_mode=start"
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$lid") == 0 ]]

# Open-ended tenancy, already scheduled beyond the exit month. Review must
# leave all records in place until the exact snapshot is confirmed.
post 303 /properties 'id=0&label=Exit&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal'
exit_prop=$(sql "SELECT id FROM properties WHERE label='Exit'")
exit_terms="property_id=$exit_prop&tenant_name=Exit+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=5&deposit=900&rent=930&charges=62&start_on=2024-11-01"
post 303 /leases "id=0&$exit_terms&end_on=&tracking_mode=start"
exit_lease=$(sql "SELECT id FROM leases WHERE property_id=$exit_prop")
exit_edit="id=$exit_lease&$exit_terms&end_on=2024-12-15"
post 200 /leases "$exit_edit"
grep -Fq '15 jours sur 31' "$tmp/response"
grep -Fq 'Provision pour charges' "$tmp/response"
exit_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$exit_key" ]]
[[ $(sql "SELECT end_on IS NULL FROM leases WHERE id=$exit_lease") == t ]]
confirm_exit="$exit_edit&retire_unpaid=true&exit_key=$exit_key&final_deadline=2024-12-05&final_rent=45000&final_charges=3000"
race "SELECT id FROM properties WHERE id=$exit_prop FOR UPDATE" /leases "$confirm_exit" /leases "$confirm_exit"
expect_race_pair '303,400'
post 400 /leases "$confirm_exit"
get 200 "/properties/$exit_prop/rent"
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE property_id=$exit_prop") == 2 ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$exit_lease AND period_start='2024-12-01' AND period_end='2024-12-15' AND charge_type='provisions' AND rent_cents=45000 AND charges_cents=3000 AND cancelled_at IS NULL") == 1 ]]
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$exit_lease") == 0 ]]
next_terms="${exit_terms%&start_on=*}&end_on=2024-12-31"
post 400 /leases "id=0&$next_terms&start_on=2024-12-15"
post 303 /leases "id=0&$next_terms&start_on=2024-12-16&tracking_mode=start"

# A newly committed credit must invalidate a previously reviewed exit.
nov=$(sql "SELECT id FROM rent_ledger WHERE property_id=$exit_prop AND period_start='2024-11-01'")
edit_nov="id=$exit_lease&$exit_terms&end_on=2024-11-15"
post 200 /leases "$edit_nov"
nov_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 303 /payments "due_id=$nov&external_reference=EXIT-CREDIT&amount=100&received_on=2024-11-05"
post 400 /leases "$edit_nov&retire_unpaid=true&exit_key=$nov_key&final_deadline=2024-11-05&final_rent=46500&final_charges=3100"
grep -Fq 'Vérifier et régulariser les versements' "$tmp/response"
grep -Fq 'Solde à vérifier : 396,00 €' "$tmp/response"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$nov") == 10000 ]]
[[ $(sql "SELECT end_on FROM leases WHERE id=$exit_lease") == 2024-12-15 ]]
# Fresh protected review for an unissued partially paid period. These requests
# are deliberately crafted to bypass the UI; the due lock must reject each.
nov_payment=$(sql "SELECT id FROM payments WHERE external_reference='EXIT-CREDIT'")
post 303 "/payments/$nov_payment/corrections" "due_id=$nov&revision=0&kind=correct&amount=110&received_on=2024-11-05&reason=Historical+correction"
post_request 303 "$nov" 'requested_on=2024-11-06&consent=yes&delivered_on=&channel='
sql "UPDATE rent_dues SET identity_confirmed=true WHERE id=$nov"
post 303 "/payment-receipts/$nov_payment" ''
get 200 "/payment-receipts/$nov_payment"
cp "$tmp/response" "$tmp/pre-held-partial.pdf"
get 200 /
grep -Fq "href=\"/rent/$nov#payment-delivery-$nov_payment\"" "$tmp/response"
post 400 /leases "$edit_nov"
nov_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$nov_key" ]]
post 303 /leases "$edit_nov&confirm_reconciliation=true&exit_key=$nov_key"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$nov") == 11000 ]]
get 200 "/rent/$nov"
grep -Fq 'Historique des corrections' "$tmp/response"
grep -Fq 'Historical correction' "$tmp/response"
grep -Fq 'Coordonnées conservées pour cette échéance' "$tmp/response"
grep -Fq 'Demandée le 06/11/2024' "$tmp/response"
grep -Fq 'Accord pour courriel recueilli' "$tmp/response"
assert_absent "action=\"/rent/$nov/identity\"" "$tmp/response"
assert_absent "action=\"/rent/$nov/request\"" "$tmp/response"
assert_absent "action=\"/payments/$nov_payment/corrections\"" "$tmp/response"
assert_absent "action=\"/payment-receipts/$nov_payment/delivery\"" "$tmp/response"
get 200 /
assert_absent "href=\"/rent/$nov#payment-delivery-$nov_payment\"" "$tmp/response"
[[ $(sql "SELECT NOT issued AND reconciliation_required FROM rent_ledger WHERE id=$nov") == t ]]
protected_http_operations() {
  post 400 /payments "due_id=$nov&external_reference=INVALID-HELD-NEW&amount=892&received_on=2024-11-06"
  grep -Fq 'Décompte initial protégé' "$tmp/response"
  grep -Fq 'id="form-error"' "$tmp/response"
  assert_absent 'id="payment-form"' "$tmp/response"
  assert_absent 'value="INVALID-HELD-NEW"' "$tmp/response"
  post 400 "/receipts/$nov" ''
  grep -Fq 'Décompte initial protégé' "$tmp/response"
  post 400 "/payment-receipts/$nov_payment" ''
  grep -Fq 'Décompte initial protégé' "$tmp/response"
  post 400 "/rent/$nov/amendment" "kind=terms&version=stale&reason=Protected&rent=1&charges=0&due_on=2024-11-05&charge_type=provisions"
  grep -Fq 'Décompte initial protégé' "$tmp/response"
  post 400 "/rent/$nov/identity" 'ownership=personal&tenant_name=Example&tenant_address=Test&rental_address=Flat&owner_name=Owner&owner_address=Office'
  grep -Fq 'Décompte initial protégé' "$tmp/response"
  post 400 "/payments/$nov_payment/corrections" "due_id=$nov&revision=0&kind=unmatch&source_version=$(due_version "$nov")&reason=Invalid"
  grep -Fq 'Décompte initial protégé' "$tmp/response"
  post 400 "/payments/$nov_payment/corrections" "due_id=$nov&revision=0&kind=reverse&reason=Invalid"
  grep -Fq 'Décompte initial protégé' "$tmp/response"
  post 400 "/payment-receipts/$nov_payment/delivery" "consent=no&delivered_on=$today&channel=paper&signed=yes"
  grep -Fq 'Décompte initial protégé' "$tmp/response"
  post_request 400 "$nov" 'requested_on=2024-11-06&consent=no&delivered_on=&channel='
  grep -Fq 'Décompte initial protégé' "$tmp/response"
}
protected_http_operations
post 303 "/rent/$nov/reconciliation" 'resolved_on=2024-11-20&note=Example+external+final+account'
protected_http_operations
[[ $(sql "SELECT NOT issued AND reconciliation_required AND paid=11000 FROM rent_ledger WHERE id=$nov") == t ]]
[[ $(sql "SELECT count(*) FROM payment_receipts WHERE payment_id=$nov_payment") == 1 ]]
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id=$nov_payment") == 1 ]]
[[ $(sql "SELECT count(*) FROM payment_receipt_deliveries WHERE payment_id=$nov_payment AND delivered_on IS NULL") == 1 ]]
get 200 "/payment-receipts/$nov_payment"
cmp "$tmp/pre-held-partial.pdf" "$tmp/response"
[[ $(sql "SELECT count(*) FROM receipt_requests WHERE due_id=$nov AND requested_on='2024-11-06' AND email_agreed") == 1 ]]
[[ $(sql "SELECT count(*) FROM payments WHERE external_reference='INVALID-HELD-NEW'") == 0 ]]
post 400 /leases "id=$exit_lease&$exit_terms&end_on=2024-11-16"
grep -Fq 'Cette version ne permet pas de modifier à nouveau les dates' "$tmp/response"

echo 'Atomic lease termination, proration, adjacent tenancy, retries and protected history passed.'

# Importing completed history without a financial boundary must not fabricate
# overdue rents. A later active lease can deliberately start tracking mid-month.
post 303 /properties 'id=0&label=Imported+history&address=Historical+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
import_prop=$(sql "SELECT id FROM properties WHERE label='Imported history'")
import_terms="property_id=$import_prop&tenant_name=Historical+only&tenant_email=&kind=empty&charge_type=provisions&due_day=5&deposit=900&rent=900&charges=60"
post 303 /leases "id=0&$import_terms&archived=yes&start_on=2024-01-01&end_on=2024-12-31"
import_lease=$(sql "SELECT id FROM leases WHERE property_id=$import_prop")
[[ $(sql "SELECT financial_tracking FROM leases WHERE id=$import_lease") == f ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$import_lease") == 0 ]]
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$import_lease") == 0 ]]
get 200 "/properties/$import_prop/leases"
grep -Fq 'Archive sans suivi financier' "$tmp/response"
get 200 "/properties/$import_prop/rent"
assert_absent 'Historical only' "$tmp/response"
get 200 /
assert_absent 'Historical only' "$tmp/response"
# Ordinary edits preserve the archive boundary; an archival record cannot be
# reopened or secretly assigned a new financial tracking start.
post 303 /leases "id=$import_lease&$import_terms&start_on=2024-01-01&end_on=2024-12-30"
post 400 /leases "id=$import_lease&$import_terms&start_on=2024-01-01&end_on="
post 400 /leases "id=$import_lease&$import_terms&start_on=2024-01-01&end_on=2024-12-30&tracking_start_on=2024-02-01"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$import_lease") == 0 ]]

active_terms="${import_terms/Historical+only/Active+import}"
tracking=$(sql "SELECT (date_trunc('month',current_date)-interval '1 month'+interval '14 days')::date")
tracking_end=$(sql "SELECT (date_trunc('month',current_date)-interval '1 day')::date")
post 400 /leases "id=0&$active_terms&start_on=2025-01-01&end_on="
grep -Fq 'Choisissez le suivi depuis le début du bail' "$tmp/response"
post 400 /leases "id=0&$active_terms&start_on=2025-01-01&end_on=&tracking_start_on=2024-12-31"
post 303 /leases "id=0&$active_terms&start_on=2025-01-01&end_on=&tracking_start_on=$tracking"
active_import=$(sql "SELECT id FROM leases WHERE property_id=$import_prop AND end_on IS NULL")
[[ $(sql "SELECT tracking_start_on FROM leases WHERE id=$active_import") == "$tracking" ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$active_import") == 1 ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$active_import AND period_start<'$tracking'") == 0 ]]
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$active_import AND period_start='$tracking' AND period_end='$tracking_end' AND partial") == 1 ]]
get 200 "/properties/$import_prop/leases"
grep -Fq 'Historique antérieur inconnu' "$tmp/response"
get 200 /
grep -Fq 'Active import' "$tmp/response"
post 400 /partial "lease_id=$active_import&start=2025-01-01&end=2025-01-31&rent=900&charges=60&due_on=2025-01-05&charge_type=provisions"
post 303 /partial "lease_id=$active_import&start=$tracking&end=$tracking_end&rent=400&charges=30&due_on=$tracking&charge_type=provisions"
get 200 "/properties/$import_prop/rent"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$active_import") == 2 ]]
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$active_import") == 0 ]]
[[ $(sql "SELECT count(*) FROM payments WHERE due_id IN (SELECT id FROM rent_dues WHERE lease_id IN ($active_import,$import_lease))") == 0 ]]
echo 'Historical imports, explicit partial financial boundaries and genuine tracked dues passed.'

# Cross-feature regression: archive-only history and the explicit cutoff
# survive closing an active import with an already received current credit.
active_current=$(sql "SELECT id FROM rent_dues WHERE lease_id=$active_import AND period_start=date_trunc('month',current_date)::date")
post 303 /payments "due_id=$active_current&external_reference=IMPORT-EXIT-CREDIT&amount=100&received_on=$tracking_end"
import_exit="id=$active_import&$active_terms&start_on=2025-01-01&end_on=$tracking_end&departure_on=$tracking_end&keys_returned_on=$tracking_end"
post 400 /leases "$import_exit"
import_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$import_key" ]]
post 303 /leases "$import_exit&confirm_reconciliation=true&exit_key=$import_key"
[[ $(sql "SELECT financial_tracking AND tracking_start_on='$tracking' AND end_on='$tracking_end' FROM leases WHERE id=$active_import") == t ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$active_import") == 2 ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$active_import AND period_start<'$tracking'") == 0 ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$import_lease") == 0 ]]
[[ $(sql "SELECT reconciliation_required AND paid=10000 FROM rent_ledger WHERE id=$active_current") == t ]]
get 200 "/properties/$import_prop/rent?month=&filter=reconciliation"
grep -Fq 'Régularisation à vérifier' "$tmp/response"
echo 'Historical tracking boundary survives protected departure.'

# A contemporary partial boundary can propose terms, but cannot create a due
# until confirmed; an amendment invalidates an already rendered proposal.
post 303 /properties 'id=0&label=Proposal&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal'
proposal_prop=$(sql "SELECT id FROM properties WHERE label='Proposal'")
current_day=$(sql "SELECT current_date")
month_days=$(sql "SELECT extract(day FROM date_trunc('month',current_date)+interval '1 month - 1 day')::integer")
proposal_terms="property_id=$proposal_prop&tenant_name=Proposal+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=1&deposit=0&rent=3100&charges=310&start_on=$current_day&end_on=$current_day"
post 303 /leases "id=0&$proposal_terms"
proposal_lease=$(sql "SELECT id FROM leases WHERE property_id=$proposal_prop")
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$proposal_lease") == 0 ]]
get 200 "/properties/$proposal_prop/rent"
grep -Fq "Proposition modifiable : 1 jour(s) sur $month_days" "$tmp/response"
proposal_revision=$(sed -n 's/.*name="proposal_revision" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$proposal_revision" ]]
[[ $(sql "SELECT partial_terms_known FROM leases WHERE id=$proposal_lease") == t ]]
post 303 /leases "id=$proposal_lease&${proposal_terms/rent=3100/rent=3000}&terms_effective_on=$this_month"
[[ $(sql "SELECT partial_terms_known FROM leases WHERE id=$proposal_lease") == f ]]
proposal_form="lease_id=$proposal_lease&start=$current_day&end=$current_day&due_on=$current_day&rent=100&charges=10&charge_type=provisions"
post 400 /partial "$proposal_form&proposal_revision=$proposal_revision"
assert_absent 'name="proposal_revision"' "$tmp/response"
assert_absent 'name="rent" inputmode="decimal" required value="100"' "$tmp/response"
get 200 "/properties/$proposal_prop/rent"
assert_absent 'name="proposal_revision"' "$tmp/response"
grep -Fq 'Les conditions applicables à cette période ne sont pas établies' "$tmp/response"
post 303 /partial "$proposal_form"
[[ $(sql "SELECT rent_cents+charges_cents FROM rent_dues WHERE lease_id=$proposal_lease AND cancelled_at IS NULL") == 11000 ]]
echo 'Explicit proposal confirmation and stale amendment protection passed.'

# Direct edit after idle months: no dashboard/rent GET before the edit.
post 303 /properties 'id=0&label=Effective+terms+fixture&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal'
change_prop=$(sql "SELECT id FROM properties WHERE label='Effective terms fixture'")
old_start=$(sql "SELECT (date_trunc('month',current_date)-interval '2 months')::date")
effective=$(sql "SELECT date_trunc('month',current_date)::date")
change_lease=$(sql "INSERT INTO leases(property_id,tenant_name,tenant_email,kind,start_on,rent_cents,charges_cents,charge_type,due_day,deposit_cents,tracking_start_on) VALUES($change_prop,'Fictitious change','','empty','$old_start',90000,10000,'provisions',5,0,'$old_start') RETURNING id")
existing_due=$(sql "INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type) VALUES($change_lease,'$old_start',('$old_start'::date+interval '1 month - 1 day')::date,'$old_start',90000,10000,'provisions') RETURNING id")
old_owner=$(sql "SELECT owner_name FROM rent_dues WHERE id=$existing_due")
post 303 /properties "id=$change_prop&label=Effective+terms+fixture&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal&use_profile=false&landlord_name=Changed+owner&landlord_address=Changed+address"
get 200 "/properties/$change_prop/lease?edit=$change_lease"
version=$(sql "SELECT xmin::text FROM leases WHERE id=$change_lease")
grep -Fq "name=\"lease_version\" value=\"$version\"" "$tmp/response"
change_form="id=$change_lease&property_id=$change_prop&tenant_name=Fictitious+change&tenant_email=&kind=empty&start_on=$old_start&end_on=&rent=950&charges=110&charge_type=provisions&due_day=5&deposit=0&lease_version=$version"
post 400 /leases "$change_form"
post 400 /leases "$change_form&terms_effective_on=$effective"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$change_lease") == 1 ]]
post 303 /leases "$change_form&terms_effective_on=$effective&confirm_old_terms=yes"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$change_lease AND period_start<'$effective' AND rent_cents=90000 AND charges_cents=10000") == 2 ]]
[[ $(sql "SELECT rent_cents||'|'||charges_cents FROM rent_dues WHERE lease_id=$change_lease AND period_start='$effective'") == '95000|11000' ]]
if [[ "$effective" != "$(sql 'SELECT current_date')" ]]; then
  [[ $(sql "SELECT identity_confirmed FROM rent_dues WHERE lease_id=$change_lease AND period_start='$effective'") == f ]]
fi
[[ $(sql "SELECT identity_confirmed FROM rent_dues WHERE id=$existing_due") == f ]]
[[ $(sql "SELECT owner_name FROM rent_dues WHERE id=$existing_due") == "$old_owner" ]]
[[ $(sql "SELECT owner_name FROM rent_dues WHERE lease_id=$change_lease AND period_start='$effective'") == 'Changed owner' ]]
old_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$change_lease AND period_start<'$effective' ORDER BY period_start DESC LIMIT 1")
[[ $(sql "SELECT identity_confirmed FROM rent_dues WHERE id=$old_due") == f ]]
post 400 /leases "$change_form&terms_effective_on=$effective&confirm_old_terms=yes"
grep -Fq 'Ce bail a été modifié' "$tmp/response"
grep -Fq "name=\"lease_version\" value=\"$version\"" "$tmp/response"
[[ $(sql "SELECT rent_cents FROM leases WHERE id=$change_lease") == 95000 ]]
next_month=$(sql "SELECT (date_trunc('month',current_date)+interval '1 month')::date")
new_version=$(sql "SELECT xmin::text FROM leases WHERE id=$change_lease")
future_form="${change_form/lease_version=$version/lease_version=$new_version}"
future_form="${future_form/rent=950/rent=970}"
post 400 /leases "$future_form&terms_effective_on=$effective"
post 303 /leases "$future_form&terms_effective_on=$next_month"
[[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$change_lease AND valid_until='$next_month' AND rent_cents=95000") == 1 ]]
[[ $(sql "SELECT rent_cents FROM rent_dues WHERE lease_id=$change_lease AND period_start='$effective'") == 95000 ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$change_lease AND period_start='$next_month'") == 0 ]]
post 303 /properties 'id=0&label=Archive+unknown+fixture&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal'
unknown_prop=$(sql "SELECT id FROM properties WHERE label='Archive unknown fixture'")
post 303 /leases "id=0&property_id=$unknown_prop&tenant_name=Unknown+historical&tenant_email=&kind=empty&start_on=2024-01-01&end_on=2024-12-31&archived=yes&rent=&charges=&charge_type=&due_day=&deposit="
[[ $(sql "SELECT count(*) FROM leases WHERE property_id=$unknown_prop AND NOT financial_tracking AND rent_cents IS NULL AND charges_cents IS NULL AND deposit_cents IS NULL AND due_day IS NULL AND charge_type IS NULL") == 1 ]]
[[ $(sql "SELECT count(*) FROM rent_dues d JOIN leases l ON l.id=d.lease_id WHERE l.property_id=$unknown_prop") == 0 ]]
get 200 "/properties/$unknown_prop/leases"
grep -Fq 'Non renseigné' "$tmp/response"
echo 'Effective lease terms, stale edits, and unknown archive facts passed.'

# Cancelled dues retain original input and complete financial revision chains
# in a separate read-only lease archive, never in the current claims ledger.
post 303 /properties 'id=0&label=Audit+history&address=Audit+history+address&kind=Studio&rooms=1&surface=30&ownership=personal'
audit_prop=$(sql "SELECT id FROM properties WHERE label='Audit history'")
audit_terms="property_id=$audit_prop&tenant_name=Archive+audit&tenant_email=&kind=empty&charge_type=provisions&due_day=1&deposit=100&rent=100&charges=0&start_on=2024-01-01"
post 303 /leases "id=0&$audit_terms&end_on=2024-03-31&tracking_mode=start"
audit_lease=$(sql "SELECT id FROM leases WHERE property_id=$audit_prop")
audit_src=$(sql "SELECT id FROM rent_ledger WHERE property_id=$audit_prop AND period_start='2024-01-01'")
audit_reverse=$(sql "SELECT id FROM rent_ledger WHERE property_id=$audit_prop AND period_start='2024-03-01'")
post 303 /properties 'id=0&label=Audit+target&address=Audit+target+address&kind=Studio&rooms=1&surface=30&ownership=personal'
audit_target_prop=$(sql "SELECT id FROM properties WHERE label='Audit target'")
post 303 /leases "id=0&property_id=$audit_target_prop&tenant_name=Audit+target&tenant_email=&kind=empty&charge_type=provisions&due_day=1&deposit=100&rent=100&charges=0&start_on=2024-01-01&end_on=2024-01-31&tracking_mode=start"
audit_target=$(sql "SELECT id FROM rent_ledger WHERE property_id=$audit_target_prop")
# Historical identities are drafts until explicitly confirmed from supporting evidence.
[[ $(sql "SELECT identity_confirmed FROM rent_dues WHERE id=$audit_src") == f ]]
[[ $(sql "SELECT identity_confirmed FROM rent_dues WHERE id=$audit_target") == f ]]
post 303 "/rent/$audit_src/identity" 'ownership=personal&tenant_name=Archive+audit&tenant_address=Audit+history+address&rental_address=Audit+history+address&owner_name=New+profile&owner_address=Changed+address'
post 303 "/rent/$audit_target/identity" 'ownership=personal&tenant_name=Audit+target&tenant_address=Audit+target+address&rental_address=Audit+target+address&owner_name=New+profile&owner_address=Changed+address'
post 303 /payments "due_id=$audit_src&external_reference=AUDIT-MOVE&amount=100&received_on=2024-01-01"
post 303 /payments "due_id=$audit_src&external_reference=AUDIT-REFUND&amount=50&received_on=2024-01-02"
audit_move_payment=$(sql "SELECT id FROM payments WHERE external_reference='AUDIT-MOVE'")
audit_refund_payment=$(sql "SELECT id FROM payments WHERE external_reference='AUDIT-REFUND'")
post 303 "/payments/$audit_refund_payment/corrections" "due_id=$audit_src&revision=0&kind=refund&amount=50&refund_on=2024-01-03&reason=Real+refund"
# Preserve the original property list even when the real transfer opens a due
# belonging to another property. The bank allocation still follows its target.
audit_context="from=property&month=&filter=late&property=$audit_prop&page=2"
audit_transfer_status=$(request -sS -D "$tmp/audit-transfer-headers" -o /dev/null -w '%{http_code}' -H "Origin: $base" -d "due_id=$audit_src&revision=0&kind=transfer&source_version=$(due_version "$audit_src")&target=$(transfer_target "$audit_target")&reason=Wrong+due" "$base/payments/$audit_move_payment/corrections?$audit_context")
[[ "$audit_transfer_status" == 303 ]]
grep -ixF "location: /rent/$audit_target?$audit_context" <(tr -d '\r' < "$tmp/audit-transfer-headers")
get 200 "/rent/$audit_target?$audit_context"
grep -Fq "href=\"/properties/$audit_prop/rent?month=&#38;filter=late&#38;property=0&#38;page=2\"" "$tmp/response"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$audit_src") == 0 ]]
audit_amend_version=$(due_version "$audit_src")
post 400 "/rent/$audit_src/amendment" "kind=identity&version=$audit_amend_version&reason=Protected+history&ownership=sci&tenant_name=Archive+audit&tenant_address=Audit+history+address&rental_address=Audit+history+address&owner_name=New+profile&owner_address=Changed+address"
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$audit_src") == 0 ]]
post 303 /payments "due_id=$audit_reverse&external_reference=AUDIT-REVERSE&amount=20&received_on=2024-03-01"
audit_reverse_payment=$(sql "SELECT id FROM payments WHERE external_reference='AUDIT-REVERSE'")
post 303 "/payments/$audit_reverse_payment/corrections" "due_id=$audit_reverse&revision=0&kind=reverse&reason=Erroneous+entry"
audit_edit="id=$audit_lease&$audit_terms&end_on=2024-01-15&departure_on=2024-01-15&keys_returned_on=2024-01-15"
post 200 /leases "$audit_edit"
audit_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$audit_key" ]]
audit_version=$(sed -n 's/.*name="lease_version" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$audit_version" ]]
post 303 /leases "$audit_edit&lease_version=$audit_version&retire_unpaid=true&exit_key=$audit_key&final_deadline=2024-01-01&final_rent=4839&final_charges=0"
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE id IN ($audit_src,$audit_reverse)") == 0 ]]
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id IN ($audit_move_payment,$audit_refund_payment,$audit_reverse_payment)") == 3 ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$audit_target") == 10000 ]]
get 404 "/rent/$audit_src"
get 200 "/properties/$audit_prop/leases"
grep -Fq "href=\"/leases/$audit_lease/financial-history\"" "$tmp/response"
get 200 "/leases/$audit_lease/financial-history"
for evidence in 'AUDIT-REFUND' 'Remboursement réel déclaré' '03/01/2024' '50,00 € remboursés' 'AUDIT-MOVE' 'Réaffectation' 'AUDIT-REVERSE' 'Annulation de saisie' 'Erroneous entry'; do
  grep -Fq "$evidence" "$tmp/response"
done
assert_absent 'method="post"' "$tmp/response"
post 404 /payments "due_id=$audit_src&amount=1&received_on=2024-01-01&external_reference=AUDIT-CANCELLED"
get 200 "/rent?month=&property=$audit_prop"
assert_absent "id=\"due-$audit_src\"" "$tmp/response"
echo 'Cancelled history preserves real refunds, moved credits and reversed entries without resurrecting claims.'

# The key date is recorded only on the lease, and verified deposit reminders
# stay independent of the dashboard's visible month. Unverified or conflicting
# facts create a verification task, never an invented repayment claim.
get 200 "/leases/$audit_lease/review"
grep -Fq 'Remise des clés enregistrée dans le bail : 15/01/2024' "$tmp/response"
assert_absent 'name="keys"' "$tmp/response"
for month in 2024-01 2025-02; do
  get 200 "/?month=$month"
  grep -Fq 'Dépôt à vérifier · Audit history' "$tmp/response"
  assert_absent 'Dépôt à restituer · Audit history' "$tmp/response"
done
post_review 400 "/leases/$audit_lease/review" 'revision=0&lease_keys_on=2024-01-14&same=yes&received=100&deductions=0&deposit_state=pending'
post_review 400 "/leases/$audit_lease/review" 'revision=0&lease_keys_on=2024-01-15&keys=2024-01-14&same=yes&received=100&deductions=0&deposit_state=pending'
post_review 400 "/leases/$audit_lease/review" 'revision=0&lease_keys_on=2024-01-15&same=yes&deposit_state=pending'
post_review 303 "/leases/$audit_lease/review" 'revision=0&lease_keys_on=2024-01-15&same=yes&received=100&deductions=0&deposit_state=pending'
audit_revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$audit_lease")
for month in 2024-01 2025-02; do
  get 200 "/?month=$month"
  grep -Fq "href=\"/leases/$audit_lease/review#review-group-6\"" "$tmp/response"
  grep -Fq 'Dépôt à restituer · Audit history' "$tmp/response"
  assert_absent 'Dépôt à vérifier · Audit history' "$tmp/response"
  [[ $(grep -oF "href=\"/leases/$audit_lease/review#review-group-6\"" "$tmp/response" | wc -l) == 1 ]]
done
post_review 400 "/leases/$audit_lease/review" "revision=$audit_revision&lease_keys_on=2024-01-15&same=yes&received=100&deductions=0&deposit_state=returned&deposit_returned_on=9999-12-31&deposit_returned_amount=100&deposit_reference=Fake"
post_review 400 "/leases/$audit_lease/review" "revision=$audit_revision&lease_keys_on=2024-01-15&same=yes&received=100&deductions=0&deposit_state=returned&deposit_returned_on=2023-12-31&deposit_returned_amount=100&deposit_reference=Before+lease"
post_review 303 "/leases/$audit_lease/review" "revision=$audit_revision&lease_keys_on=2024-01-15&same=yes&received=100&deductions=0&deposit_state=returned&deposit_returned_on=2024-01-20&deposit_returned_amount=100&deposit_reference=Fictional+bank+proof"
get 200 "/leases/$audit_lease/review"
grep -Fq 'Restitution intégrale déclarée effectuée' "$tmp/response"
get 200 /
assert_absent "href=\"/leases/$audit_lease/review#review-group-6\"" "$tmp/response"
audit_completed=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$audit_lease")
post_review 400 "/leases/$audit_lease/review" "revision=$audit_completed&lease_keys_on=2024-01-15&same=yes&received=100&deductions=0&deposit_state=pending"
[[ $(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$audit_lease") == "$audit_completed" ]]
# Legacy conflicting known facts are preserved in the previous immutable review.
sql "INSERT INTO lease_reviews(lease_id,facts) VALUES($audit_lease,'{\"keys\":\"2024-01-14\",\"same\":\"yes\",\"received\":\"100\",\"deductions\":\"0\",\"deposit_keys\":\"2024-01-15\",\"deposit_state\":\"pending\"}')"
legacy_revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$audit_lease")
get 200 "/leases/$audit_lease/review"
grep -Fq 'Ancienne date de remise dans un contrôle : 14/01/2024' "$tmp/response"
get 200 /
grep -Fq 'Dépôt à vérifier · Audit history' "$tmp/response"
assert_absent 'Dépôt à restituer · Audit history' "$tmp/response"
post_review 303 "/leases/$audit_lease/review" "revision=$legacy_revision&lease_keys_on=2024-01-15&keys_resolution=use_lease&same=yes&received=100&deductions=0&deposit_state=pending"
[[ $(sql "SELECT facts->>'keys' FROM lease_reviews WHERE id=$legacy_revision") == 2024-01-14 ]]
get 200 /
grep -Fq "href=\"/leases/$audit_lease/review#review-group-6\"" "$tmp/response"
echo 'Deposit reminder uses one actual key date, verified outstanding balance and immutable completion review.'

# A change to the authoritative actual key date invalidates a verified
# outstanding deposit review, and a response from the old review cannot reapply it.
last_deposit_revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$audit_lease")
key_edit_version=$(sql "SELECT xmin::text FROM leases WHERE id=$audit_lease")
post 303 /leases "${audit_edit/keys_returned_on=2024-01-15/keys_returned_on=2024-01-14}&lease_version=$key_edit_version"
get 200 /
grep -Fq 'Dépôt à vérifier · Audit history' "$tmp/response"
assert_absent 'Dépôt à restituer · Audit history' "$tmp/response"
post_review 400 "/leases/$audit_lease/review" "revision=$last_deposit_revision&lease_keys_on=2024-01-15&same=yes&received=100&deductions=0&deposit_state=pending"
[[ $(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$audit_lease") == "$last_deposit_revision" ]]
post_review 303 "/leases/$audit_lease/review" "revision=$last_deposit_revision&lease_keys_on=2024-01-14&same=yes&received=100&deductions=0&deposit_state=pending"
get 200 /
grep -Fq "href=\"/leases/$audit_lease/review#review-group-6\"" "$tmp/response"

# A historical archive with unknown contract amounts may record factual keys,
# but without an independently verified deposit the dashboard asserts no claim.
unknown_lease=$(sql "SELECT id FROM leases WHERE property_id=$unknown_prop")
unknown_version=$(sql "SELECT xmin::text FROM leases WHERE id=$unknown_lease")
post 303 /leases "id=$unknown_lease&lease_version=$unknown_version&property_id=$unknown_prop&tenant_name=Unknown+historical&tenant_email=&kind=empty&start_on=2024-01-01&end_on=2024-12-31&keys_returned_on=2024-12-31&rent=&charges=&charge_type=&due_day=&deposit="
get 200 "/leases/$unknown_lease/review"
grep -Fq 'Loyer ou dépôt à vérifier.' "$tmp/response"
grep -Fq 'Remise des clés enregistrée dans le bail : 31/12/2024' "$tmp/response"
post_review 400 "/leases/$unknown_lease/review" 'revision=0&lease_keys_on=2024-12-31&same=yes&deposit_state=pending'
get 200 /
grep -Fq "href=\"/leases/$unknown_lease/review#review-group-6\"" "$tmp/response"
grep -Fq 'Dépôt historique à vérifier' "$tmp/response"
post_review 400 "/leases/$unknown_lease/review" 'revision=0&lease_keys_on=2024-12-31&received=100&deductions=0&deposit_state=none_due'
post_review 400 "/leases/$unknown_lease/review" 'revision=0&lease_keys_on=2024-12-31&received=0&deposit_state=none_due'
post_review 303 "/leases/$unknown_lease/review" 'revision=0&lease_keys_on=2024-12-31&received=0&deductions=0&deposit_state=none_due'
get 200 "/leases/$unknown_lease/review"
grep -Fq 'Aucun solde à restituer, confirmé.' "$tmp/response"
get 200 /
assert_absent "href=\"/leases/$unknown_lease/review#review-group-6\"" "$tmp/response"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$unknown_lease") == 0 ]]
[[ $(sql "SELECT rent_cents IS NULL AND deposit_cents IS NULL FROM leases WHERE id=$unknown_lease") == t ]]
zero_revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$unknown_lease")
unknown_version=$(sql "SELECT xmin::text FROM leases WHERE id=$unknown_lease")
post 303 /leases "id=$unknown_lease&lease_version=$unknown_version&property_id=$unknown_prop&tenant_name=Unknown+historical&tenant_email=&kind=empty&start_on=2024-01-01&end_on=2024-12-31&keys_returned_on=2024-12-30&rent=&charges=&charge_type=&due_day=&deposit="
get 200 /
grep -Fq "href=\"/leases/$unknown_lease/review#review-group-6\"" "$tmp/response"
grep -Fq 'Dépôt historique à vérifier' "$tmp/response"
post_review 400 "/leases/$unknown_lease/review" "revision=$zero_revision&lease_keys_on=2024-12-31&received=0&deductions=0&deposit_state=none_due"
post_review 303 "/leases/$unknown_lease/review" "revision=$zero_revision&lease_keys_on=2024-12-30&received=0&deductions=0&deposit_state=none_due"
get 200 /
assert_absent "href=\"/leases/$unknown_lease/review#review-group-6\"" "$tmp/response"
echo 'Authoritative key amendment requests verification again; archive unknown is not a claim and confirmed zero stops the task.'

# A single due can be amended with its original snapshot and an audited reason.
# Payment history, issued PDFs, stale forms and departure confirmation are protected.
post 303 /properties 'id=0&label=Due+amendment+fixture&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal'
amend_prop=$(sql "SELECT id FROM properties WHERE label='Due amendment fixture'")
amend_terms="property_id=$amend_prop&tenant_name=Fictitious+amendment&tenant_email=&kind=empty&start_on=2024-01-01&rent=100&charges=10&charge_type=provisions&due_day=5&deposit=0"
post 303 /leases "id=0&$amend_terms&end_on=2024-03-31&tracking_mode=start"
amend_lease=$(sql "SELECT id FROM leases WHERE property_id=$amend_prop")
amend_jan=$(sql "SELECT id FROM rent_dues WHERE lease_id=$amend_lease AND period_start='2024-01-01'")
amend_feb=$(sql "SELECT id FROM rent_dues WHERE lease_id=$amend_lease AND period_start='2024-02-01'")
amend_mar=$(sql "SELECT id FROM rent_dues WHERE lease_id=$amend_lease AND period_start='2024-03-01'")
amend_parties='ownership=personal&tenant_name=Tenant+fictitious&tenant_address=Test&rental_address=Test&owner_name=Fictitious+owner&owner_address=Fictitious+address'
for due in "$amend_jan" "$amend_feb"; do
  post 303 "/rent/$due/identity" "$amend_parties"
done
amend_version=$(due_version "$amend_jan")
get 200 "/rent/$amend_jan"
grep -Fq 'Rectifier une échéance' "$tmp/response"
grep -Fq "name=\"version\" value=\"$amend_version\"" "$tmp/response"
amend_values='kind=terms&rent=105&charges=15&charge_type=provisions&due_on=2024-01-03'
post 400 "/rent/$amend_jan/amendment" "$amend_values&version=$amend_version&reason="
post 400 "/rent/$amend_jan/amendment" "${amend_values/rent=105/rent=bad}&version=$amend_version&reason=Invalid"
grep -Fq 'value="bad"' "$tmp/response"
post 400 "/rent/$amend_jan/amendment" "${amend_values/charge_type=provisions/charge_type=invalid}&version=$amend_version&reason=Invalid"
grep -Fq 'selected disabled>Choisissez le mode applicable' "$tmp/response"
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$amend_jan") == 0 ]]
post 303 "/rent/$amend_jan/amendment" "$amend_values&version=$amend_version&reason=Verified+charge+error"
[[ $(sql "SELECT rent_cents||'|'||charges_cents||'|'||due_on FROM rent_dues WHERE id=$amend_jan") == '10500|1500|2024-01-03' ]]
[[ $(sql "SELECT rent_cents||'|'||charges_cents FROM leases WHERE id=$amend_lease") == '10000|1000' ]]
[[ $(sql "SELECT rent_cents||'|'||charges_cents FROM rent_dues WHERE id=$amend_feb") == '10000|1000' ]]
[[ $(sql "SELECT (before_state->>'rent_cents')||'|'||(after_state->>'rent_cents') FROM due_snapshot_changes WHERE due_id=$amend_jan") == '10000|10500' ]]
post 400 "/rent/$amend_jan/amendment" "$amend_values&version=$amend_version&reason=Stale"
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$amend_jan") == 1 ]]
amend_version=$(due_version "$amend_jan")
post 400 "/rent/$amend_jan/amendment" "$amend_values&version=$amend_version&reason=No+change"
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$amend_jan") == 1 ]]
post 303 "/rent/$amend_jan/amendment" "kind=identity&version=$amend_version&reason=Correct+tenant&${amend_parties/Tenant+fictitious/Corrected+tenant}"
[[ $(sql "SELECT (before_state->>'tenant_name')||'|'||(after_state->>'tenant_name') FROM due_snapshot_changes WHERE due_id=$amend_jan AND kind='identity'") == 'Tenant fictitious|Corrected tenant' ]]
get 200 "/rent/$amend_jan"
grep -Fq "Historique des rectifications de l’échéance" "$tmp/response"
grep -Fq 'Verified charge error' "$tmp/response"
grep -Fq 'Correct tenant' "$tmp/response"
amend_version=$(due_version "$amend_jan")
post 303 /payments "due_id=$amend_jan&external_reference=AMEND-CREDIT&amount=50&received_on=2024-01-05"
post 400 "/rent/$amend_jan/amendment" "$amend_values&version=$amend_version&reason=Stale+payment"
amend_version=$(due_version "$amend_jan")
post 400 "/rent/$amend_jan/amendment" "$amend_values&version=$amend_version&reason=Active+payment"
post 400 "/rent/$amend_jan/amendment" "kind=identity&version=$amend_version&reason=Wrong+owner&${amend_parties/ownership=personal/ownership=sci}"
amend_payment=$(sql "SELECT id FROM payments WHERE external_reference='AMEND-CREDIT'")
post 303 "/payments/$amend_payment/corrections" "due_id=$amend_jan&revision=0&kind=reverse&reason=Incorrect+entry"
amend_version=$(due_version "$amend_jan")
post 400 "/rent/$amend_jan/amendment" "kind=identity&version=$amend_version&reason=Wrong+owner&${amend_parties/ownership=personal/ownership=sci}"
post 303 "/rent/$amend_jan/amendment" "kind=identity&version=$amend_version&reason=Correct+spelling&${amend_parties/Tenant+fictitious/Final+tenant}"
post 303 /payments "due_id=$amend_jan&external_reference=AMEND-PARTIAL&amount=50&received_on=2024-01-06"
amend_partial=$(sql "SELECT id FROM payments WHERE external_reference='AMEND-PARTIAL'")
amend_version=$(due_version "$amend_jan")
post 303 "/rent/$amend_jan/amendment" "kind=identity&version=$amend_version&reason=Last+tenant+typo&${amend_parties/Tenant+fictitious/Final+tenant+spelling}"
post 400 "/payment-receipts/$amend_partial?version=$amend_version" ''
post 400 "/payment-receipts/$amend_partial" ''
amend_version=$(due_version "$amend_jan")
post 303 "/payment-receipts/$amend_partial?version=$amend_version" ''
post 303 "/payment-receipts/$amend_partial" ''
request -fsS "$base/payment-receipts/$amend_partial" > "$tmp/amend-partial.pdf"
amend_version=$(due_version "$amend_jan")
post 400 "/rent/$amend_jan/amendment" "kind=identity&version=$amend_version&reason=Protected&$amend_parties"
post 400 "/rent/$amend_jan/amendment" "$amend_values&version=$amend_version&reason=Protected"
request -fsS "$base/payment-receipts/$amend_partial" > "$tmp/amend-partial-repeat.pdf"
cmp "$tmp/amend-partial.pdf" "$tmp/amend-partial-repeat.pdf"
post 303 /payments "due_id=$amend_feb&external_reference=AMEND-FULL&amount=110&received_on=2024-02-05"
amend_version=$(due_version "$amend_feb")
post 303 "/rent/$amend_feb/amendment" "kind=identity&version=$amend_version&reason=Last+tenant+typo&${amend_parties/Tenant+fictitious/Corrected+February+tenant}"
post 400 "/receipts/$amend_feb?version=$amend_version" ''
post 400 "/receipts/$amend_feb" ''
amend_version=$(due_version "$amend_feb")
post 303 "/receipts/$amend_feb?version=$amend_version" ''
post 303 "/receipts/$amend_feb" ''
request -fsS "$base/receipts/$amend_feb" > "$tmp/amend-full.pdf"
amend_version=$(due_version "$amend_feb")
post 400 "/rent/$amend_feb/amendment" "kind=identity&version=$amend_version&reason=Protected&$amend_parties"
request -fsS "$base/receipts/$amend_feb" > "$tmp/amend-full-repeat.pdf"
cmp "$tmp/amend-full.pdf" "$tmp/amend-full-repeat.pdf"
# A previously confirmed departure review must fail after a due correction,
# even when there is no replacement prorata (whole unpaid month retired).
amend_exit="id=$amend_lease&$amend_terms&end_on=2024-02-29"
post 200 /leases "$amend_exit"
amend_exit_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$amend_exit_key" ]]
amend_mar_version=$(due_version "$amend_mar")
amend_mar_form="kind=terms&version=$amend_mar_version&rent=101&charges=10&charge_type=provisions&due_on=2024-03-06&reason=Verified+March"
race "SELECT id FROM rent_dues WHERE id=$amend_mar FOR UPDATE" "/rent/$amend_mar/amendment" "$amend_mar_form" "/rent/$amend_mar/amendment" "$amend_mar_form"
expect_race_pair '303,400'
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$amend_mar") == 1 ]]
post 400 /leases "$amend_exit&retire_unpaid=true&exit_key=$amend_exit_key"
[[ $(sql "SELECT cancelled_at IS NULL FROM rent_dues WHERE id=$amend_mar") == t ]]
post 200 /leases "$amend_exit"
amend_exit_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 303 /leases "$amend_exit&retire_unpaid=true&exit_key=$amend_exit_key"
[[ $(sql "SELECT cancelled_at IS NOT NULL FROM rent_dues WHERE id=$amend_mar") == t ]]
get 200 "/leases/$amend_lease/financial-history"
grep -Fq 'Verified March' "$tmp/response"
post 404 "/rent/$amend_mar/amendment" "kind=terms&version=$amend_mar_version&rent=103&charges=10&charge_type=provisions&due_on=2024-03-05&reason=Cancelled"
echo 'Due amendment history, protected receipts, stale payment and exit confirmations passed.'

# Record a confirmed cash credit without creating a rent payment. Its unique
# bank reference is shared with the existing allocation entry point.
bank_credit='external_reference=BANK-PENDING&amount=90&received_on=2024-01-05&bank_source=Fictional+statement'
post 303 /bank-credits "$bank_credit"
bank_id=$(sql "SELECT id FROM payments WHERE external_reference='BANK-PENDING'")
[[ $(sql "SELECT due_id IS NULL AND amount_cents=9000 FROM payments WHERE id=$bank_id") == t ]]
[[ $(sql "SELECT count(*) FROM allocated_payments WHERE id=$bank_id") == 0 ]]
post 409 /bank-credits "$bank_credit"
post 409 /bank-credits "${bank_credit/BANK-PENDING/TEST-001}"
post 400 /bank-credits 'external_reference=BANK-BAD&amount=1&received_on=9999-12-31&bank_source=Fictional'
post 400 /bank-credits 'external_reference=BANK-BAD&amount=1&received_on=2024-01-05&bank_source=Fictional&bank_ownership=sci'
post 400 /bank-credits 'external_reference=BANK-BAD&amount=1&received_on=2024-01-05&bank_source=Fictional&bank_owner_name=Unverified'
get 200 '/?month=2023-01'
grep -Fq 'Virements à rapprocher' "$tmp/response"
get 200 /bank-credits
grep -Fq 'BANK-PENDING' "$tmp/response"

post 303 /properties 'id=0&label=Bank+match+fixture&address=Fictional+rent+address&kind=Studio&rooms=1&surface=30&ownership=personal'
bank_property=$(sql "SELECT id FROM properties WHERE label='Bank match fixture'")
bank_terms="property_id=$bank_property&tenant_name=Bank+fixture+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=1&deposit=0&rent=100&charges=0&start_on=2024-01-01"
post 303 /leases "id=0&$bank_terms&end_on=2024-04-30&tracking_mode=start"
for bank_due in $(sql "SELECT id FROM rent_ledger WHERE property_id=$bank_property"); do
  post 303 "/rent/$bank_due/identity" 'ownership=personal&tenant_name=Bank+fixture+tenant&tenant_address=Fictional+rent+address&rental_address=Fictional+rent+address&owner_name=Fictional+bank+owner&owner_address=Fictional+bank+address'
done
bank_jan=$(sql "SELECT id FROM rent_ledger WHERE property_id=$bank_property AND period_start='2024-01-01'")
bank_feb=$(sql "SELECT id FROM rent_ledger WHERE property_id=$bank_property AND period_start='2024-02-01'")
bank_mar=$(sql "SELECT id FROM rent_ledger WHERE property_id=$bank_property AND period_start='2024-03-01'")
bank_apr=$(sql "SELECT id FROM rent_ledger WHERE property_id=$bank_property AND period_start='2024-04-01'")
post 409 /payments "due_id=$bank_jan&external_reference=BANK-PENDING&amount=90&received_on=2024-01-05"
# An unknown owner can remain pending or be verified explicitly; no inference
# from the credit amount or current profile. Correct the bank evidence first.
post 400 "/bank-credits/$bank_id" "revision=0&kind=allocate&target=$(bank_target "$bank_jan")&reason=Not+confirmed"
post 303 "/bank-credits/$bank_id" 'revision=0&kind=correct&amount=100&received_on=2024-01-06&bank_source=Corrected+statement&bank_ownership=personal&bank_owner_name=Fictional+bank+owner&bank_owner_address=Fictional+bank+address&reason=Verified+statement'
bank_revision=$(sql "SELECT revision FROM bank_credit_states WHERE id=$bank_id")
[[ $(sql "SELECT amount_cents||'|'||received_on FROM payments WHERE id=$bank_id") == '9000|2024-01-05' ]]
[[ $(sql "SELECT amount_cents||'|'||received_on FROM bank_credit_states WHERE id=$bank_id") == '10000|2024-01-06' ]]
post 400 "/bank-credits/$bank_id" "revision=0&kind=allocate&target=$(bank_target "$bank_jan")&confirm_owner=yes&reason=Stale"
# The SCI fixture is incompatible despite an explicit confirmation.
post 303 /properties 'id=0&label=Bank+SCI+fixture&address=Fictional+SCI+rental&kind=Studio&rooms=1&surface=30&ownership=sci&use_profile=false&landlord_name=SCI+Fictive&landlord_address=SCI+address'
bank_sci_prop=$(sql "SELECT id FROM properties WHERE label='Bank SCI fixture'")
post 303 /leases "id=0&property_id=$bank_sci_prop&tenant_name=SCI+fixture+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=1&deposit=0&rent=100&charges=0&start_on=2024-01-01&end_on=2024-01-31&tracking_mode=start"
bank_sci=$(sql "SELECT id FROM rent_ledger WHERE property_id=$bank_sci_prop")
post 303 "/rent/$bank_sci/identity" 'ownership=sci&tenant_name=SCI+fixture+tenant&tenant_address=Fictional+SCI+rental&rental_address=Fictional+SCI+rental&owner_name=SCI+Fictive&owner_address=SCI+address'
post 400 "/bank-credits/$bank_id" "revision=$bank_revision&kind=allocate&target=$(bank_target "$bank_sci")&confirm_owner=yes&reason=Wrong+owner"
# Both requests queue on the original credit; only one initial allocation is committed.
bank_jan_version=$(due_version "$bank_jan")
bank_feb_version=$(due_version "$bank_feb")
race "SELECT id FROM payments WHERE id=$bank_id FOR UPDATE" "/bank-credits/$bank_id" "revision=$bank_revision&kind=allocate&target=$(bank_target "$bank_jan")&confirm_owner=yes&reason=Bank+proof" "/bank-credits/$bank_id" "revision=$bank_revision&kind=allocate&target=$(bank_target "$bank_feb")&confirm_owner=yes&reason=Bank+proof"
expect_race_pair 303,400
bank_matched_due=$(sql "SELECT due_id FROM allocated_payments WHERE id=$bank_id")
[[ "$bank_matched_due" == "$bank_jan" || "$bank_matched_due" == "$bank_feb" ]]
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id=$bank_id AND kind='allocate' AND from_due IS NULL AND bank_ownership='personal' AND bank_owner_name='Fictional bank owner'") == 1 ]]
[[ $(sql "SELECT count(*) FROM payments WHERE external_reference='BANK-PENDING'") == 1 ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$bank_matched_due") == 10000 ]]
[[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$bank_matched_due") == 0 ]]
# Replaying the allocated personal reference against an equal SCI due cannot move it.
post 409 /payments "due_id=$bank_sci&external_reference=BANK-PENDING&amount=100&received_on=2024-01-06"
[[ $(sql "SELECT due_id FROM allocated_payments WHERE id=$bank_id") == "$bank_matched_due" ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$bank_sci") == 0 ]]
# A stale receipt form cannot issue after this standalone allocation changes the due.
if [[ "$bank_matched_due" == "$bank_jan" ]]; then
  bank_old_issue_version=$bank_jan_version
else
  bank_old_issue_version=$bank_feb_version
fi
post 400 "/receipts/$bank_matched_due?version=$bank_old_issue_version" ''
[[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$bank_matched_due") == 0 ]]
post 303 "/receipts/$bank_matched_due" ''
post 400 "/payments/$bank_id/corrections" "due_id=$bank_matched_due&revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$bank_id")&kind=unmatch&source_version=$(due_version "$bank_matched_due")&reason=Issued"
request -fsS "$base/receipts/$bank_matched_due" -o "$tmp/bank-original.pdf"
post 303 /bank-credits 'external_reference=BANK-POST-RECEIPT&amount=50&received_on=2024-01-08&bank_source=Fictional+statement'
bank_after=$(sql "SELECT id FROM payments WHERE external_reference='BANK-POST-RECEIPT'")
post 400 "/bank-credits/$bank_after" "revision=0&kind=allocate&target=$(bank_target "$bank_matched_due")&confirm_owner=yes&reason=Settled"
[[ $(sql "SELECT count(*) FROM allocated_payments WHERE id=$bank_after") == 0 ]]
request -fsS "$base/receipts/$bank_matched_due" -o "$tmp/bank-unchanged.pdf"
cmp "$tmp/bank-original.pdf" "$tmp/bank-unchanged.pdf"
# Unknown owner explicitly verified on initial match, then an erroneous
# allocation is reversed; the subsequent withdrawn due keeps all evidence.
post 303 /bank-credits 'external_reference=BANK-RETIRED&amount=20&received_on=2024-03-01&bank_source=Fictional+statement'
bank_retired=$(sql "SELECT id FROM payments WHERE external_reference='BANK-RETIRED'")
bank_amend_version=$(due_version "$bank_mar")
post 303 "/bank-credits/$bank_retired" "revision=0&kind=allocate&target=$(bank_target "$bank_mar")&confirm_owner=yes&reason=Verified+statement"
bank_alloc_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$bank_retired")
# A match also invalidates a previously opened due correction form.
post 400 "/rent/$bank_mar/amendment" "kind=terms&version=$bank_amend_version&rent=101&charges=0&charge_type=provisions&due_on=2024-03-01&reason=Stale+standalone+allocation"
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$bank_mar") == 0 ]]
post 303 "/payments/$bank_retired/corrections" "due_id=$bank_mar&revision=$bank_alloc_revision&kind=reverse&reason=Erroneous+credit"
[[ $(sql "SELECT count(*) FROM allocated_payments WHERE id=$bank_retired") == 0 ]]
[[ $(sql "SELECT original_ownership IS NULL AND bank_ownership IS NULL AND verified_ownership='personal' AND verified_owner_name='Fictional bank owner' AND last_kind='reverse' FROM bank_credit_states WHERE id=$bank_retired") == t ]]
# Even after reversal, first-match evidence protects the confirmed owner.
bank_amend_version=$(due_version "$bank_mar")
post 400 "/rent/$bank_mar/amendment" "kind=identity&version=$bank_amend_version&reason=Wrong+owner&ownership=sci&tenant_name=Bank+fixture+tenant&tenant_address=Fictional+rent+address&rental_address=Fictional+rent+address&owner_name=SCI+Fictive&owner_address=SCI+address"
[[ $(sql "SELECT ownership='personal' AND owner_name='Fictional bank owner' FROM rent_dues WHERE id=$bank_mar") == t ]]
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$bank_mar") == 0 ]]
# Protected partial receipt chronology cannot be changed by a late match.
post 303 /payments "due_id=$bank_apr&external_reference=BANK-PARTIAL&amount=10&received_on=2024-04-05"
bank_partial=$(sql "SELECT id FROM payments WHERE external_reference='BANK-PARTIAL'")
post 303 "/payment-receipts/$bank_partial" ''
post 400 "/payments/$bank_partial/corrections" "due_id=$bank_apr&revision=0&kind=unmatch&source_version=$(due_version "$bank_apr")&reason=Issued+partial"
post 303 /bank-credits 'external_reference=BANK-BACKDATED&amount=20&received_on=2024-04-01&bank_source=Fictional+statement'
bank_back=$(sql "SELECT id FROM payments WHERE external_reference='BANK-BACKDATED'")
post 400 "/bank-credits/$bank_back" "revision=0&kind=allocate&target=$(bank_target "$bank_apr")&confirm_owner=yes&reason=Protected+prefix"
post 303 "/bank-credits/$bank_back" 'revision=0&kind=reverse&reason=Duplicate+entry+error'
[[ $(sql "SELECT amount_cents FROM bank_credit_states WHERE id=$bank_back") == 0 ]]
post 409 /bank-credits 'external_reference=BANK-BACKDATED&amount=20&received_on=2024-04-01&bank_source=Fictional+statement'
post 303 /bank-credits 'external_reference=BANK-DECLARATION&amount=20&received_on=2024-04-01&bank_source=Fictional&bank_ownership=personal&bank_owner_name=Fictional+bank+owner&bank_owner_address=Fictional+bank+address'
bank_declaration=$(sql "SELECT id FROM payments WHERE external_reference='BANK-DECLARATION'")
post 303 "/bank-credits/$bank_declaration" 'revision=0&kind=correct&amount=20&received_on=2024-04-01&bank_source=Fictional&reason=Owner+not+verified'
[[ $(sql "SELECT original_ownership='personal' AND bank_ownership IS NULL FROM bank_credit_states WHERE id=$bank_declaration") == t ]]
get 200 /bank-credits
grep -Fq 'Détention rectifiée : non vérifiée' "$tmp/response"
bank_declaration_revision=$(sql "SELECT revision FROM bank_credit_states WHERE id=$bank_declaration")
post 303 "/bank-credits/$bank_declaration" "revision=$bank_declaration_revision&kind=reverse&reason=Erroneous+entry"
# A stale balance is not silently accepted; a later fully refunded credit
# retains its real outgoing date and the verified receiving account.
post 303 /bank-credits 'external_reference=BANK-REFUNDABLE&amount=20&received_on=2024-04-06&bank_source=Fictional+statement'
bank_refundable=$(sql "SELECT id FROM payments WHERE external_reference='BANK-REFUNDABLE'")
bank_stale_target=$(bank_target "$bank_apr")
post 303 /payments "due_id=$bank_apr&external_reference=BANK-BALANCE-CHANGED&amount=1&received_on=2024-04-06"
post 400 "/bank-credits/$bank_refundable" "revision=0&kind=allocate&target=$bank_stale_target&confirm_owner=yes&reason=Stale+balance"
# Same-balance chronology corrections also invalidate a standalone match.
bank_stale_target=$(bank_target "$bank_apr")
bank_balance_credit=$(sql "SELECT id FROM payments WHERE external_reference='BANK-BALANCE-CHANGED'")
post 303 "/payments/$bank_balance_credit/corrections" "due_id=$bank_apr&revision=0&kind=correct&amount=1&received_on=2024-04-07&reason=Verified+date"
post 400 "/bank-credits/$bank_refundable" "revision=0&kind=allocate&target=$bank_stale_target&confirm_owner=yes&reason=Stale+chronology"
post 303 "/bank-credits/$bank_refundable" "revision=0&kind=allocate&target=$(bank_target "$bank_apr")&confirm_owner=yes&reason=Verified+statement"
post 303 /payments "due_id=$bank_apr&external_reference=BANK-OVERPAID&amount=100&received_on=2024-04-07"
bank_refund_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$bank_refundable")
post 303 "/payments/$bank_refundable/corrections" "due_id=$bank_apr&revision=$bank_refund_revision&kind=refund&amount=20&refund_on=2024-04-08&reason=Actual+bank+refund"
[[ $(sql "SELECT amount_cents=0 AND last_kind='refund' AND verified_ownership='personal' AND original_ownership IS NULL FROM bank_credit_states WHERE id=$bank_refundable") == t ]]
[[ $(sql "SELECT refund_on||'|'||refund_cents FROM payment_changes WHERE payment_id=$bank_refundable AND kind='refund'") == '2024-04-08|2000' ]]
get 200 /bank-credits
grep -Fq 'Versement intégralement remboursé' "$tmp/response"
grep -Fq 'Date réelle du remboursement : 08/04/2024' "$tmp/response"
grep -Fq 'Compte vérifié lors du rapprochement' "$tmp/response"

# Existing archived period history understands a null original due and
# shows the first match as a distinct audit event (no fabricated original due).
# Retire only March via a separate historical fixture with no protected money.
post 303 /properties 'id=0&label=Bank+archive+fixture&address=Fictional+archive&kind=Studio&rooms=1&surface=30&ownership=personal'
bank_archive_prop=$(sql "SELECT id FROM properties WHERE label='Bank archive fixture'")
bank_archive_terms="property_id=$bank_archive_prop&tenant_name=Archive+bank+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=1&deposit=0&rent=100&charges=0&start_on=2024-01-01"
post 303 /leases "id=0&$bank_archive_terms&end_on=2024-02-29&tracking_mode=start"
bank_archive_lease=$(sql "SELECT id FROM leases WHERE property_id=$bank_archive_prop")
bank_archive_due=$(sql "SELECT id FROM rent_ledger WHERE property_id=$bank_archive_prop AND period_start='2024-02-01'")
post 303 "/rent/$bank_archive_due/identity" 'ownership=personal&tenant_name=Archive+bank+tenant&tenant_address=Fictional+archive&rental_address=Fictional+archive&owner_name=Fictional+bank+owner&owner_address=Fictional+bank+address'
post 303 /bank-credits 'external_reference=BANK-AUDIT&amount=20&received_on=2024-02-01&bank_source=Fictional+statement'
bank_archive_payment=$(sql "SELECT id FROM payments WHERE external_reference='BANK-AUDIT'")
post 303 "/bank-credits/$bank_archive_payment" "revision=0&kind=allocate&target=$(bank_target "$bank_archive_due")&confirm_owner=yes&reason=Verified+statement"
bank_archive_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$bank_archive_payment")
post 303 "/payments/$bank_archive_payment/corrections" "due_id=$bank_archive_due&revision=$bank_archive_revision&kind=transfer&source_version=$(due_version "$bank_archive_due")&target=$(transfer_target "$bank_mar")&reason=Wrong+due"
bank_archive_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$bank_archive_payment")
post 303 "/payments/$bank_archive_payment/corrections" "due_id=$bank_mar&revision=$bank_archive_revision&kind=reverse&reason=Erroneous+credit"
[[ $(sql "SELECT original_ownership IS NULL AND verified_ownership='personal' AND verified_owner_name='Fictional bank owner' AND last_kind='reverse' FROM bank_credit_states WHERE id=$bank_archive_payment") == t ]]
bank_archive_edit="id=$bank_archive_lease&$bank_archive_terms&end_on=2024-01-31"
post 200 /leases "$bank_archive_edit"
bank_archive_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$bank_archive_key" ]]
post 303 /leases "$bank_archive_edit&retire_unpaid=true&exit_key=$bank_archive_key"
get 200 "/leases/$bank_archive_lease/financial-history"
grep -Fq 'BANK-AUDIT' "$tmp/response"
grep -Fq 'Virement initialement non rapproché' "$tmp/response"
grep -Fq 'Rapprochement du virement' "$tmp/response"
grep -Fq 'Annulation de saisie' "$tmp/response"
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE id=$bank_archive_due") == 0 ]]
get 200 /bank-credits
grep -Fq 'BANK-POST-RECEIPT' "$tmp/response"
# Whichever entry point wins the unique reference, only one original credit is stored.
request -sS -o "$tmp/bank-direct-race-body" -w '%{http_code}' -H "Origin: $base" -d "due_id=$bank_sci&external_reference=BANK-CROSS-RACE&amount=10&received_on=2024-01-05&due_version=$(due_version "$bank_sci")" "$base/payments" > "$tmp/bank-direct-race-status" &
bank_direct_pid=$!
request -sS -o "$tmp/bank-unmatched-race-body" -w '%{http_code}' -H "Origin: $base" -d 'external_reference=BANK-CROSS-RACE&amount=10&received_on=2024-01-05&bank_source=Fictional' "$base/bank-credits" > "$tmp/bank-unmatched-race-status" &
bank_unmatched_pid=$!
wait "$bank_direct_pid"
wait "$bank_unmatched_pid"
race_first=$(cat "$tmp/bank-direct-race-status")
race_second=$(cat "$tmp/bank-unmatched-race-status")
expect_race_pair 303,409
[[ $(sql "SELECT count(*) FROM payments WHERE external_reference='BANK-CROSS-RACE'") == 1 ]]
echo 'Unmatched bank credits preserve one original reference, explicit owner verification, concurrent match safety and archived histories.'

# A real credit misallocated to rent must be releasable without a reversal,
# including one originally entered on a due. Review source evidence separately.
post 303 /properties 'id=0&label=Released+bank+fixture&address=Fictional+release+address&kind=Studio&rooms=1&surface=30&ownership=personal'
release_prop=$(sql "SELECT id FROM properties WHERE label='Released bank fixture'")
release_terms="property_id=$release_prop&tenant_name=Release+fixture&tenant_email=&kind=empty&charge_type=provisions&due_day=1&deposit=0&rent=100&charges=0&start_on=2024-01-01"
post 303 /leases "id=0&$release_terms&end_on=2024-04-30&tracking_mode=start"
release_lease=$(sql "SELECT id FROM leases WHERE property_id=$release_prop")
for release_due in $(sql "SELECT id FROM rent_ledger WHERE property_id=$release_prop"); do
  post 303 "/rent/$release_due/identity" 'ownership=personal&tenant_name=Release+fixture&tenant_address=Fictional+release+address&rental_address=Fictional+release+address&owner_name=Fictional+bank+owner&owner_address=Fictional+bank+address'
done
release_jan=$(sql "SELECT id FROM rent_ledger WHERE property_id=$release_prop AND period_start='2024-01-01'")
release_feb=$(sql "SELECT id FROM rent_ledger WHERE property_id=$release_prop AND period_start='2024-02-01'")
release_mar=$(sql "SELECT id FROM rent_ledger WHERE property_id=$release_prop AND period_start='2024-03-01'")
release_apr=$(sql "SELECT id FROM rent_ledger WHERE property_id=$release_prop AND period_start='2024-04-01'")

post 303 /payments "due_id=$release_apr&external_reference=RELEASE-DIRECT&amount=35&received_on=2024-02-02"
released=$(sql "SELECT id FROM payments WHERE external_reference='RELEASE-DIRECT'")
post 303 "/payments/$released/corrections" "due_id=$release_apr&revision=0&kind=correct&amount=40&received_on=2024-02-03&reason=Verified+amount"
release_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$released")
get 200 "/rent/$release_apr"
grep -Fq 'Remettre le virement à rapprocher' "$tmp/response"
post 400 "/payments/$released/corrections" "due_id=$release_apr&revision=0&kind=unmatch&source_version=$(due_version "$release_apr")&reason=Stale"
post 400 "/payments/$released/corrections" "due_id=$release_apr&revision=$release_revision&kind=unmatch&source_version=$(due_version "$release_apr")&amount=5&reason=Invalid"
post 303 "/payments/$released/corrections" "due_id=$release_apr&revision=$release_revision&kind=unmatch&source_version=$(due_version "$release_apr")&reason=Wrong+period"
post 400 "/payments/$released/corrections" "due_id=$release_apr&revision=$release_revision&kind=unmatch&source_version=$(due_version "$release_apr")&reason=Replay"
[[ $(sql "SELECT due_id=$release_apr AND amount_cents=3500 AND received_on='2024-02-02' FROM payments WHERE id=$released") == t ]]
[[ $(sql "SELECT due_id IS NULL AND amount_cents=4000 AND received_on='2024-02-03' AND original_source IS NULL AND bank_source IS NULL AND verified_ownership IS NULL FROM bank_credit_states WHERE id=$released") == t ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$release_apr") == 0 ]]
[[ $(sql "SELECT count(*) FROM allocated_payments WHERE id=$released") == 0 ]]
get 200 "/rent/$release_apr"
grep -Fq 'Remis à rapprocher' "$tmp/response"
grep -Fq 'conservés comme crédit non affecté' "$tmp/response"
get 200 /bank-credits
grep -Fq 'Source bancaire non renseignée' "$tmp/response"
grep -Fq 'Renseigner la source bancaire' "$tmp/response"
get 200 '/?month=2023-01'
grep -Fq 'Virements à rapprocher' "$tmp/response"
release_revision=$(sql "SELECT revision FROM bank_credit_states WHERE id=$released")
post 400 "/bank-credits/$released" "revision=$release_revision&kind=allocate&target=$(bank_target "$release_jan")&confirm_owner=yes&reason=Missing+source"
post 303 "/bank-credits/$released" "revision=$release_revision&kind=correct&amount=40&received_on=2024-02-03&bank_source=Verified+statement&bank_ownership=personal&bank_owner_name=Fictional+bank+owner&bank_owner_address=Fictional+bank+address&reason=Verified+bank+source"
release_revision=$(sql "SELECT revision FROM bank_credit_states WHERE id=$released")
post 400 "/bank-credits/$released" "revision=$release_revision&kind=allocate&target=$(bank_target "$bank_sci")&confirm_owner=yes&reason=Incompatible"
post 303 "/bank-credits/$released" "revision=$release_revision&kind=allocate&target=$(bank_target "$release_jan")&confirm_owner=yes&reason=Corrected+period"
[[ $(sql "SELECT count(*) FROM payments WHERE external_reference='RELEASE-DIRECT'") == 1 ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$release_jan") == 4000 ]]
release_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$released")
post 303 "/payments/$released/corrections" "due_id=$release_jan&revision=$release_revision&kind=unmatch&source_version=$(due_version "$release_jan")&reason=Recheck+period"
[[ $(sql "SELECT due_id IS NULL AND verified_ownership='personal' AND original_source IS NULL AND amount_cents=4000 FROM bank_credit_states WHERE id=$released") == t ]]
# Retire the now-unpaid original April due, preserving its full credit history.
post 200 /leases "id=$release_lease&$release_terms&end_on=2024-03-31"
release_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$release_key" ]]
post 303 /leases "id=$release_lease&$release_terms&end_on=2024-03-31&retire_unpaid=true&exit_key=$release_key"
get 200 "/leases/$release_lease/financial-history"
grep -Fq 'RELEASE-DIRECT' "$tmp/response"
grep -Fq 'Remis à rapprocher' "$tmp/response"
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE id=$release_apr") == 0 ]]
post 404 "/payments/$released/corrections" "due_id=$release_apr&revision=$release_revision&kind=unmatch&source_version=$(due_version "$release_apr")&reason=Retired"

# A standalone credit can match, release and match again repeatedly. Its
# independently verified receiving owner cannot be overwritten by later edits.
post 303 /bank-credits 'external_reference=RELEASE-STANDALONE&amount=60&received_on=2024-02-01&bank_source=Verified+statement'
standalone=$(sql "SELECT id FROM payments WHERE external_reference='RELEASE-STANDALONE'")
post 303 "/bank-credits/$standalone" "revision=0&kind=allocate&target=$(bank_target "$release_feb")&confirm_owner=yes&reason=Verified"
standalone_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$standalone")
release_form="due_id=$release_feb&revision=$standalone_revision&kind=unmatch&source_version=$(due_version "$release_feb")&reason=Wrong+period"
race "SELECT id FROM rent_dues WHERE id=$release_feb FOR UPDATE" "/payments/$standalone/corrections" "$release_form" "/payments/$standalone/corrections" "$release_form"
expect_race_pair 303,400
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id=$standalone AND kind='unmatch'") == 1 ]]
standalone_revision=$(sql "SELECT revision FROM bank_credit_states WHERE id=$standalone")
post 400 "/bank-credits/$standalone" "revision=$standalone_revision&kind=correct&amount=60&received_on=2024-02-01&bank_source=Verified+statement&bank_ownership=sci&bank_owner_name=SCI+Fictive&bank_owner_address=SCI+address&reason=Different+owner"
post 400 "/bank-credits/$standalone" "revision=$standalone_revision&kind=allocate&target=$(bank_target "$bank_sci")&confirm_owner=yes&reason=Different+owner"
post 303 "/bank-credits/$standalone" "revision=$standalone_revision&kind=allocate&target=$(bank_target "$release_mar")&confirm_owner=yes&reason=Corrected"
standalone_revision=$(sql "SELECT revision FROM allocated_payments WHERE id=$standalone")
post 303 "/payments/$standalone/corrections" "due_id=$release_mar&revision=$standalone_revision&kind=unmatch&source_version=$(due_version "$release_mar")&reason=Recheck"
standalone_revision=$(sql "SELECT revision FROM bank_credit_states WHERE id=$standalone")
post 303 "/bank-credits/$standalone" "revision=$standalone_revision&kind=allocate&target=$(bank_target "$release_feb")&confirm_owner=yes&reason=Verified+again"
[[ $(sql "SELECT count(*) FROM bank_credit_states WHERE id=$standalone AND due_id=$release_feb AND amount_cents=6000 AND received_on='2024-02-01' AND verified_ownership='personal' AND verified_owner_name='Fictional bank owner' AND original_ownership IS NULL") == 1 ]]
[[ $(sql "SELECT count(*) FROM payments WHERE external_reference='RELEASE-STANDALONE'") == 1 ]]
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id=$standalone AND kind='allocate'") == 3 ]]
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id IN ($released,$standalone) AND kind IN ('reverse','refund')") == 0 ]]
[[ $(sql "SELECT sum(paid) FROM rent_ledger WHERE property_id=$release_prop") == 6000 ]]
post 409 /bank-credits 'external_reference=RELEASE-DIRECT&amount=40&received_on=2024-02-03&bank_source=Verified+statement'
get 200 /bank-credits
grep -Fq 'RELEASE-STANDALONE' "$tmp/response"
echo 'Release and repeated match preserve real cash, owner evidence, protected periods and the original reference.'

# A mistaken declaration can be corrected without rewriting its evidence.
document_revision() {
  get 200 "$1"
  grep -o 'name="revision" value="[^"]*"' "$tmp/response" | head -n 1 | cut -d '"' -f 4
}
today=$(sql 'SELECT current_date')
full_review=/documents/quittance/1/correction
full_revision=$(document_revision "$full_review")
[[ -n "$full_revision" ]]
post 400 "$full_review" "revision=$full_revision&kind=delivery&reason=&consent=no&channel=&delivered_on=&signed="
post 400 "$full_review" "revision=$full_revision&kind=delivery&reason=Invalid+email&consent=no&channel=email&delivered_on=$today&signed=yes"
[[ $(sql 'SELECT count(*) FROM document_review_events') == 0 ]]
post 303 "$full_review" "revision=$full_revision&kind=delivery&reason=Erreur+de+remise&consent=no&channel=&delivered_on=&signed="
[[ $(sql "SELECT count(*) FROM document_review_events WHERE receipt_due_id=1 AND kind='delivery' AND old_delivered_on IS NOT NULL AND old_channel='email' AND new_delivered_on IS NULL") == 1 ]]
[[ $(sql 'SELECT delivered_on IS NULL AND NOT signed_confirmed FROM receipt_requests WHERE due_id=1') == t ]]
post 400 "$full_review" "revision=$full_revision&kind=delivery&reason=Stale&consent=no&channel=paper&delivered_on=$today&signed=yes"
post_request 400 1 "consent=no&channel=paper&delivered_on=$today&signed=yes"
get 200 '/?month=2020-01'
grep -Fq 'Quittance à remettre · Appartement test' "$tmp/response"
full_revision=$(document_revision "$full_review")
post 303 "$full_review" "revision=$full_revision&kind=rectification_open&reason=Signalement+erroné"
get 200 '/?month=2020-01'
assert_absent 'Quittance à remettre · Appartement test' "$tmp/response"
full_revision=$(document_revision "$full_review")
post 400 "$full_review" "revision=$full_revision&kind=rectification_cancelled&reason="
post 303 "$full_review" "revision=$full_revision&kind=rectification_cancelled&reason=Original+vérifié"
post 400 "$full_review" "revision=$full_revision&kind=rectification_cancelled&reason=Replay"
get 200 '/?month=2020-01'
grep -Fq 'Quittance à remettre · Appartement test' "$tmp/response"
assert_absent 'Document à rectifier · Appartement test' "$tmp/response"
full_revision=$(document_revision "$full_review")
post 303 "$full_review" "revision=$full_revision&kind=delivery&reason=Remise+réelle&consent=no&channel=paper&delivered_on=$today&signed=yes"
[[ $(sql "SELECT count(*) FROM document_review_events WHERE receipt_due_id=1 AND kind='delivery'") == 2 ]]
get 200 '/?month=2020-01'
assert_absent 'Quittance à remettre · Appartement test' "$tmp/response"
get 200 "$full_review"
grep -Fq 'Avant :' "$tmp/response"
grep -Fq 'Après :' "$tmp/response"
request -fsS "$base/receipts/1" -o "$tmp/original-after-correction.pdf"
cmp "$tmp/receipt.pdf" "$tmp/original-after-correction.pdf"

# Superseded partial receipt can retract a false handover but does not become a new delivery task.
partial_review=/documents/recu/1/correction
partial_revision=$(document_revision "$partial_review")
post 303 "$partial_review" "revision=$partial_revision&kind=delivery&reason=Erreur+historique&consent=no&channel=&delivered_on=&signed="
[[ $(sql "SELECT count(*) FROM document_review_events WHERE payment_receipt_id=1 AND old_delivered_on IS NOT NULL AND new_delivered_on IS NULL") == 1 ]]
# Even an observed current token cannot bypass the reasoned correction workflow.
post_partial_delivery 400 1 "$partial_delivery&consent=yes"
grep -Fq 'Consultez la correction du document' "$tmp/response"
[[ $(sql "SELECT NOT email_agreed AND delivered_on IS NULL FROM payment_receipt_deliveries WHERE payment_id=1") == t ]]
get 200 '/?month=2020-01'
assert_absent 'Reçu à remettre · Appartement test' "$tmp/response"
request -fsS "$base/payment-receipts/1" -o "$tmp/original-partial-after-correction.pdf"
cmp "$tmp/partial-receipt.pdf" "$tmp/original-partial-after-correction.pdf"

# An external document correction never asserts automatic revocation, issue or delivery.
full_revision=$(document_revision "$full_review")
post 303 "$full_review" "revision=$full_revision&kind=rectification_open&reason=Coordonnées+erronées"
get 200 '/?month=2020-01'
grep -Fq 'Document à rectifier · Appartement test' "$tmp/response"
get 200 "/documents?property=1&month=$(sql "SELECT to_char(period_start,'YYYY-MM') FROM rent_dues WHERE id=1")"
grep -Fq 'Original · rectification à effectuer hors application' "$tmp/response"
get 200 /rent/1
assert_absent 'Signez la quittance avant sa remise.' "$tmp/response"
full_revision=$(document_revision "$full_review")
post 303 "$full_review" "revision=$full_revision&kind=delivery&reason=Erreur+détectée+pendant+rectification&consent=no&channel=&delivered_on=&signed="
get 200 '/?month=2020-01'
grep -Fq 'Document à rectifier · Appartement test' "$tmp/response"
assert_absent 'Quittance à remettre · Appartement test' "$tmp/response"
full_revision=$(document_revision "$full_review")
post 400 "$full_review" "revision=$full_revision&kind=rectification_resolved&reason=Document+externe&evidence_on=9999-12-31&evidence_reference=PIECE-FICTIVE"
post 400 "$full_review" "revision=$full_revision&kind=rectification_resolved&reason=Document+externe&evidence_on=$today&evidence_reference="
post 303 "$full_review" "revision=$full_revision&kind=rectification_resolved&reason=Document+externe&evidence_on=$today&evidence_reference=PIECE-FICTIVE"
post 400 "$full_review" "revision=$full_revision&kind=rectification_resolved&reason=Replay&evidence_on=$today&evidence_reference=PIECE-FICTIVE"
get 200 "$full_review"
grep -Fq 'PIECE-FICTIVE' "$tmp/response"
grep -Fq "Le document ci-dessous est toujours l’original" "$tmp/response"
grep -Fq 'PDF rectificatif non archivé' "$tmp/response"
full_revision=$(document_revision "$full_review")
post 303 "$full_review" "revision=$full_revision&kind=delivery&reason=Nouvelle+preuve+originale&consent=no&channel=paper&delivered_on=$today&signed=yes"
# The external replacement is a distinct immutable archive.
correction_id=$(sql "SELECT id FROM document_review_events WHERE receipt_due_id=1 AND kind='rectification_resolved'")
upload_path="$full_review/$correction_id/pdf"
full_revision=$(document_revision "$full_review")
printf 'not a pdf' > "$tmp/not-a-pdf"
upload_status() {
  request -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -H "Content-Type: application/pdf" --data-binary "@$1" "$base$upload_path?revision=$2&verified=$3"
}
[[ $(upload_status "$tmp/not-a-pdf" "$full_revision" yes) == 400 ]]
[[ $(upload_status "$tmp/receipt.pdf" "$full_revision" no) == 400 ]]
[[ $(request -sS -o "$tmp/response" -w '%{http_code}' -H 'Origin: https://untrusted.example' -H 'Content-Type: application/pdf' --data-binary "@$tmp/receipt.pdf" "$base$upload_path?revision=$full_revision&verified=yes") == 403 ]]
[[ $(request -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -H 'Content-Type: text/plain' --data-binary "@$tmp/receipt.pdf" "$base$upload_path?revision=$full_revision&verified=yes") == 400 ]]
[[ $(request -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -H 'Content-Type: application/pdf' --data-binary "@$tmp/receipt.pdf" "$base$partial_review/$correction_id/pdf?revision=$full_revision&verified=yes") == 400 ]]
head -c 2097153 /dev/zero > "$tmp/oversized.pdf"
[[ $(upload_status "$tmp/oversized.pdf" "$full_revision" yes) == 413 ]]
# Add a trailing newline to get distinct valid fixture bytes.
{ cat "$tmp/receipt.pdf"; printf '\n'; } > "$tmp/rectified.pdf"
[[ $(upload_status "$tmp/rectified.pdf" "$full_revision" yes) == 303 ]]
[[ $(upload_status "$tmp/receipt.pdf" "$full_revision" yes) == 400 ]]
request -fsS "$base/documents/rectification/$correction_id/pdf" -D "$tmp/rectified-headers" -o "$tmp/rectified-download.pdf"
cmp "$tmp/rectified.pdf" "$tmp/rectified-download.pdf"
grep -Fiq 'content-type: application/pdf' "$tmp/rectified-headers"
grep -Fiq "content-disposition: attachment; filename=rectificatif-$correction_id.pdf" "$tmp/rectified-headers"
grep -Fiq 'x-content-type-options: nosniff' "$tmp/rectified-headers"
get 200 "$full_review"
grep -Fq 'PDF rectificatif archivé séparément' "$tmp/response"
get 200 '/?month=2020-01'
grep -Fq 'Rectificatif à remettre · Appartement test' "$tmp/response"
full_revision=$(document_revision "$full_review")
post 400 "$full_review" "revision=$full_revision&kind=rectification_delivery&reason=Invalid+email&consent=no&channel=email&delivered_on=$today&signed=yes"
post 303 "$full_review" "revision=$full_revision&kind=rectification_delivery&reason=Remise+rectificative&consent=yes&channel=email&delivered_on=$today&signed=yes"
post 400 "$full_review" "revision=$full_revision&kind=rectification_delivery&reason=Replay&consent=yes&channel=email&delivered_on=$today&signed=yes"
[[ $(sql "SELECT count(*) FROM document_review_events WHERE rectification_event_id=$correction_id AND new_delivered_on IS NOT NULL AND new_channel='email'") == 1 ]]
[[ $(sql "SELECT channel FROM receipt_requests WHERE due_id=1") == paper ]]
get 200 "/documents?property=1&month=$(sql "SELECT to_char(period_start,'YYYY-MM') FROM rent_dues WHERE id=1")"
grep -Fq 'Original · rectification extérieure déclarée' "$tmp/response"
get 200 '/?month=2020-01'
assert_absent 'Document à rectifier · Appartement test' "$tmp/response"
assert_absent 'Rectificatif à remettre · Appartement test' "$tmp/response"
# Abandoning a mistaken second flag restores the already archived and delivered rectificatif.
full_revision=$(document_revision "$full_review")
post 303 "$full_review" "revision=$full_revision&kind=rectification_open&reason=Signalement+ultérieur"
full_revision=$(document_revision "$full_review")
post 303 "$full_review" "revision=$full_revision&kind=rectification_cancelled&reason=Rectificatif+précédent+correct"
get 200 "$full_review"
grep -Fq 'PDF rectificatif archivé séparément' "$tmp/response"
grep -Fq 'Rectification abandonnée après vérification' "$tmp/response"
get 200 '/?month=2020-01'
assert_absent 'Document à rectifier · Appartement test' "$tmp/response"
assert_absent 'Rectificatif à remettre · Appartement test' "$tmp/response"
[[ $(sql 'SELECT count(*) FROM document_review_events WHERE receipt_due_id=1') == 11 ]]
[[ $(sql 'SELECT count(*) FROM document_rectification_pdfs') == 1 ]]
[[ $(sql 'SELECT count(*) FROM receipts WHERE due_id=1') == 1 ]]
[[ $(sql 'SELECT paid FROM rent_ledger WHERE id=1') == 100000 ]]
request -fsS "$base/receipts/1" -o "$tmp/original-after-rectification.pdf"
cmp "$tmp/receipt.pdf" "$tmp/original-after-rectification.pdf"

# An older PDF may not have had any delivery row. A discovered original
# handover after flagging an error must preserve the previous unknown state.
sql "DELETE FROM receipt_requests WHERE due_id=$jan"
legacy_review="/documents/quittance/$jan/correction"
legacy_version=$(document_revision "$legacy_review")
post 303 "$legacy_review" "revision=$legacy_version&kind=rectification_open&reason=Erreur+historique"
legacy_version=$(document_revision "$legacy_review")
post 303 "$legacy_review" "revision=$legacy_version&kind=delivery&reason=Justificatif+ancien&consent=no&channel=paper&delivered_on=$today&signed=yes"
[[ $(sql "SELECT count(*) FROM document_review_events WHERE receipt_due_id=$jan AND kind='delivery' AND old_email_agreed IS NULL AND new_delivered_on IS NOT NULL") == 1 ]]
get 200 "$legacy_review"
grep -Fq 'Avant : Remise non renseignée (historique)' "$tmp/response"

# A protected departure does not acquire new mutations from the correction endpoint.
get 200 "/documents/recu/$nov_payment/correction"
assert_absent 'method="post"' "$tmp/response"
held_revision=$(document_revision "/documents/recu/$nov_payment/correction" || true)
post 400 "/documents/recu/$nov_payment/correction" "revision=$held_revision&kind=rectification_open&reason=Blocked"
echo 'Handover corrections, external rectification declarations, immutable PDF and protected periods passed.'

# A payment must attest the due and credit history actually displayed by its form.
# Stale forms cannot assign money to a corrected owner or reuse an earlier balance.
post 303 /properties 'id=0&label=Stale+financial+fixture&address=4+rue+Fictive&kind=Studio&rooms=1&surface=30&ownership=personal'
stale_prop=$(sql "SELECT id FROM properties WHERE label='Stale financial fixture'")
post 303 /leases "id=0&property_id=$stale_prop&tenant_name=Stale+fixture+tenant&tenant_email=&kind=empty&start_on=2024-01-01&end_on=2024-04-30&tracking_mode=start&rent=100&charges=20&charge_type=provisions&due_day=5&deposit=0"
stale_lease=$(sql "SELECT id FROM leases WHERE property_id=$stale_prop")
stale_jan=$(sql "SELECT id FROM rent_dues WHERE lease_id=$stale_lease AND period_start='2024-01-01'")
stale_feb=$(sql "SELECT id FROM rent_dues WHERE lease_id=$stale_lease AND period_start='2024-02-01'")
stale_mar=$(sql "SELECT id FROM rent_dues WHERE lease_id=$stale_lease AND period_start='2024-03-01'")
stale_apr=$(sql "SELECT id FROM rent_dues WHERE lease_id=$stale_lease AND period_start='2024-04-01'")
stale_parties='ownership=personal&tenant_name=Stale+tenant&tenant_address=Fictitious+address&rental_address=Fictitious+address&owner_name=Fictitious+owner&owner_address=Fictitious+owner+address'
for due in "$stale_jan" "$stale_feb" "$stale_mar" "$stale_apr"; do
  post 303 "/rent/$due/identity" "$stale_parties"
done
stale_version=$(due_version "$stale_jan")
get 200 "/rent/$stale_jan"
grep -Fq "name=\"due_version\" value=\"$stale_version\"" "$tmp/response"
stale_credit="due_id=$stale_jan&external_reference=STALE-FINANCIAL-1&amount=120&received_on=2024-01-05"
# Bypass the test convenience helper: a missing version is never authorized.
[[ $(request -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -d "$stale_credit" "$base/payments") == 400 ]]
post 400 /payments "$stale_credit&due_version="
post 303 "/rent/$stale_jan/amendment" "kind=terms&version=$stale_version&rent=125&charges=25&charge_type=provisions&due_on=2024-01-05&reason=Revised"
post 400 /payments "$stale_credit&due_version=$stale_version"
grep -Fq "L’échéance a changé." "$tmp/response"
assert_absent 'value="STALE-FINANCIAL-1"' "$tmp/response"
grep -Fq 'name="amount" required inputmode="decimal" value="150,00"' "$tmp/response"
stale_version=$(due_version "$stale_jan")
post 303 "/rent/$stale_jan/amendment" "kind=identity&version=$stale_version&reason=Verified+identity&${stale_parties/Stale+tenant/Corrected+tenant}"
post 400 /payments "$stale_credit&due_version=$stale_version"
[[ $(sql "SELECT count(*) FROM payments WHERE due_id=$stale_jan") == 0 ]]
stale_version=$(due_version "$stale_jan")
post 303 /payments "$stale_credit&due_version=$stale_version"
# Same reference remains a duplicate, even if its old token is no longer current.
post 409 /payments "$stale_credit&due_version=$stale_version"
post 400 /payments "${stale_credit/STALE-FINANCIAL-1/STALE-FINANCIAL-2}&due_version=$stale_version"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$stale_jan") == 12000 ]]
post 303 /payments "${stale_credit/STALE-FINANCIAL-1/STALE-FINANCIAL-2}"
# A fresh confirmed real overpayment remains representable.
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$stale_jan") == 24000 ]]

# Concurrent distinct references from the same observation: only one entry fits
# that snapshot; the other operator must recheck the new balance.
stale_feb_version=$(due_version "$stale_feb")
race "SELECT id FROM rent_dues WHERE id=$stale_feb FOR UPDATE" /payments "due_id=$stale_feb&external_reference=STALE-RACE-1&amount=40&received_on=2024-02-05&due_version=$stale_feb_version" /payments "due_id=$stale_feb&external_reference=STALE-RACE-2&amount=40&received_on=2024-02-05&due_version=$stale_feb_version"
expect_race_pair 303,400
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$stale_feb") == 4000 ]]

# Reallocation checks both observed dues, including same-balance revisions on
# the target, and forces a fresh selection after a stale target rejection.
stale_move_payment=$(sql "SELECT id FROM payments WHERE external_reference='STALE-FINANCIAL-1'")
stale_move_path="/payments/$stale_move_payment/corrections"
stale_source=$(due_version "$stale_jan")
stale_target=$(transfer_target "$stale_mar")
get 200 "/rent/$stale_jan"
grep -Fq "name=\"source_version\" value=\"$stale_source\"" "$tmp/response"
grep -Fq "value=\"$stale_target\"" "$tmp/response"
move_form="due_id=$stale_jan&revision=0&kind=transfer&source_version=$stale_source&target=$stale_target&reason=Verified+move"
post 400 "$stale_move_path" "due_id=$stale_jan&revision=0&kind=transfer&target=$stale_target&reason=Missing+source+version"
post 400 "$stale_move_path" "due_id=$stale_jan&revision=0&kind=transfer&source_version=$stale_source&target=$stale_mar&reason=Unversioned+target"
post 303 "/rent/$stale_mar/amendment" "kind=identity&version=$(due_version "$stale_mar")&reason=Tenant+correction&${stale_parties/Stale+tenant/Target+tenant}"
post 400 "$stale_move_path" "$move_form"
grep -Fq "L’échéance de destination a changé." "$tmp/response"
assert_absent "value=\"$stale_target\"" "$tmp/response"
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id=$stale_move_payment") == 0 ]]

post 303 /payments "due_id=$stale_mar&external_reference=STALE-TARGET-CREDIT&amount=10&received_on=2024-03-05"
stale_other_payment=$(sql "SELECT id FROM payments WHERE external_reference='STALE-TARGET-CREDIT'")
stale_target=$(transfer_target "$stale_mar")
move_form="due_id=$stale_jan&revision=0&kind=transfer&source_version=$stale_source&target=$stale_target&reason=Verified+move"
post 303 "/payments/$stale_other_payment/corrections" "due_id=$stale_mar&revision=0&kind=correct&amount=10&received_on=2024-03-06&reason=Corrected+date"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$stale_mar") == 1000 ]]
post 400 "$stale_move_path" "$move_form"
assert_absent "value=\"$stale_target\"" "$tmp/response"

# A source-side change, even without modifying the transferred payment itself,
# also invalidates the rendered reconciliation form.
stale_target=$(transfer_target "$stale_mar")
move_form="due_id=$stale_jan&revision=0&kind=transfer&source_version=$stale_source&target=$stale_target&reason=Verified+move"
post 303 "/rent/$stale_jan/amendment" "kind=identity&version=$stale_source&reason=Typo&${stale_parties/Stale+tenant/Source+tenant}"
post 400 "$stale_move_path" "$move_form"
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id=$stale_move_payment") == 0 ]]
post 400 "$stale_move_path" "due_id=$stale_jan&revision=0&kind=unmatch&source_version=$stale_source&reason=Stale+release"
post 303 "$stale_move_path" "due_id=$stale_jan&revision=0&kind=transfer&source_version=$(due_version "$stale_jan")&target=$(transfer_target "$stale_mar")&reason=Verified+move"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$stale_jan") == 12000 ]]
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$stale_mar") == 13000 ]]
[[ $(sql "SELECT due_id FROM payments WHERE id=$stale_move_payment") == "$stale_jan" ]]
[[ $(sql "SELECT due_id FROM allocated_payments WHERE id=$stale_move_payment") == "$stale_mar" ]]
echo 'Observed payment and reallocation snapshots reject stale submits, preserve duplicate handling and support fresh real overpayments.'

# A pre-issue request is an operator declaration, not a document or a payment.
# Correct a mistaken date and then retract the erroneous request, retaining
# independent email consent and immutable evidence even after retiring the due.
post 303 /properties 'id=0&label=Request+review+fixture&address=Fictional+address&kind=Studio&rooms=1&surface=30&ownership=personal'
request_prop=$(sql "SELECT id FROM properties WHERE label='Request review fixture'")
request_terms="property_id=$request_prop&tenant_name=Fictional+request+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=5&deposit=90&rent=100&charges=10&start_on=2024-06-01"
post 303 /leases "id=0&$request_terms&end_on=2024-08-31&tracking_mode=start"
request_lease=$(sql "SELECT id FROM leases WHERE property_id=$request_prop")
request_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$request_lease AND period_start='2024-08-01'")
request_jul=$(sql "SELECT id FROM rent_dues WHERE lease_id=$request_lease AND period_start='2024-07-01'")

# A consent-only record can receive its own first actual request, without
# pretending consent was a prior request or forcing a correction of it.
post_request 303 "$request_due" 'requested_on=&consent=yes&delivered_on=&channel='
[[ $(sql "SELECT requested_on IS NULL AND email_agreed FROM receipt_requests WHERE due_id=$request_due") == t ]]
# Observe an unprotected departure while the projection has consent but no demand.
request_end="id=$request_lease&$request_terms&end_on=2024-07-31"
post 200 /leases "$request_end"
request_old_exit_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$request_old_exit_key" ]]
request_initial=$(request_revision "$request_due")
post_request 303 "$request_due" 'requested_on=2024-08-05&consent=yes&delivered_on=&channel='
request_v1=$(request_revision "$request_due")
[[ "$request_initial" != "$request_v1" ]]
get 200 "/rent/$request_due"
grep -Fq 'name="request_revision" value="'"$request_v1"'"' "$tmp/response"
grep -Fq 'Demande reçue le 05/08/2024' "$tmp/response"
[[ $(sql "SELECT requested_on||'|'||email_agreed FROM receipt_requests WHERE due_id=$request_due") == '2024-08-05|true' ]]

request_fix="/rent/$request_due/request/correction"
request_old='requested_on=2024-08-05&consent=yes&delivered_on=&channel='
request_change="request_revision=$request_v1&requested_on=2024-08-06&consent=yes&reason=Verified+incorrect+date"
# Ordinary form cannot silently mutate an existing request.
post_request 400 "$request_due" 'requested_on=2024-08-06&consent=yes&delivered_on=&channel='
post 400 "$request_fix" "request_revision=$request_v1&requested_on=&consent=yes&reason=Missing+confirmation"
post 400 "$request_fix" "request_revision=$request_v1&requested_on=2024-08-06&consent=yes&retract=yes&reason=Conflicting"
post 400 "$request_fix" "request_revision=$request_v1&requested_on=2024-08-06&consent=yes&reason="
post 400 "$request_fix" "request_revision=$request_v1&requested_on=2099-01-01&consent=yes&reason=Future"
[[ $(sql "SELECT count(*) FROM receipt_request_changes WHERE due_id=$request_due") == 0 ]]
post 303 "$request_fix" "$request_change"
post 400 "$request_fix" "$request_change"
post 400 "/rent/$request_due/request" "$request_old&request_revision=$request_v1"
request_v2=$(request_revision "$request_due")
[[ "$request_v1" != "$request_v2" ]]
[[ $(sql "SELECT old_requested_on||'|'||new_requested_on||'|'||old_email_agreed||'|'||new_email_agreed FROM receipt_request_changes WHERE due_id=$request_due") == '2024-08-05|2024-08-06|true|true' ]]

# A genuine request alone protects the due from automatic retirement.
post 400 /leases "$request_end"
request_blocked_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$request_blocked_key" ]]
[[ $(sql "SELECT end_on FROM leases WHERE id=$request_lease") == 2024-08-31 ]]

request_retract="request_revision=$request_v2&requested_on=&consent=yes&retract=yes&reason=No+actual+request"
race "SELECT id FROM rent_dues WHERE id=$request_due FOR UPDATE" "$request_fix" "$request_retract" "$request_fix" "$request_retract"
expect_race_pair '303,400'
[[ $(sql "SELECT count(*) FROM receipt_request_changes WHERE due_id=$request_due") == 2 ]]
[[ $(sql "SELECT requested_on IS NULL AND email_agreed FROM receipt_requests WHERE due_id=$request_due") == t ]]
[[ $(sql "SELECT count(*) FROM receipt_request_changes WHERE due_id=$request_due AND old_requested_on='2024-08-06' AND new_requested_on IS NULL AND old_email_agreed AND new_email_agreed") == 1 ]]
post 400 "/rent/$request_due/request" "$request_old&request_revision=$request_v2"
post 400 "$request_fix" "$request_retract"
get 200 "/rent/$request_due"
grep -Fq 'Aucune demande enregistrée' "$tmp/response"
grep -Fq 'Historique des rectifications de la demande' "$tmp/response"
grep -Fq 'No actual request' "$tmp/response"
assert_absent 'Demande reçue le' "$tmp/response"
[[ $(sql "SELECT expected||'|'||paid FROM rent_ledger WHERE id=$request_due") == '11000|0' ]]
post 400 "/receipts/$request_due" ''

# The retracted request no longer protects an otherwise unpaid period. The
# stale protected confirmation cannot create a held claim, and the fresh
# retirement preserves the complete request correction evidence.
post 400 /leases "$request_end&confirm_reconciliation=true&exit_key=$request_blocked_key"
# The previous unprotected review is stale too, despite the request returning
# to its original absent state (ABA).
post 400 /leases "$request_end&retire_unpaid=true&exit_key=$request_old_exit_key"
post 200 /leases "$request_end"
request_exit_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$request_exit_key" ]]
post 303 /leases "$request_end&retire_unpaid=true&exit_key=$request_exit_key"
[[ $(sql "SELECT cancelled_at IS NOT NULL AND NOT reconciliation_required FROM rent_dues WHERE id=$request_due") == t ]]
[[ $(sql "SELECT count(*) FROM receipt_request_changes WHERE due_id=$request_due") == 2 ]]
get 200 "/leases/$request_lease/financial-history"
grep -Fq 'Rectification de la demande de quittance' "$tmp/response"
grep -Fq 'No actual request' "$tmp/response"
grep -Fq 'Demande déclarée le 06/08/2024' "$tmp/response"
assert_absent 'method="post"' "$tmp/response"
post 404 "$request_fix" "request_revision=$(request_revision "$request_due")&requested_on=2024-08-05&consent=yes&reason=Retired"

# A second erroneous demand is withdrawn without inventing consent. An actual
# later receipt remains optional, and the stale pre-PDF form cannot rewrite it.
post_request 303 "$request_jul" 'requested_on=2024-07-05&consent=no&delivered_on=&channel='
request_jul_revision=$(request_revision "$request_jul")
post 303 "/rent/$request_jul/request/correction" "request_revision=$request_jul_revision&requested_on=&consent=no&retract=yes&reason=Mistaken+demand"
post_request 303 "$request_jul" 'requested_on=2024-07-06&consent=no&delivered_on=&channel='
[[ $(sql "SELECT requested_on FROM receipt_requests WHERE due_id=$request_jul") == 2024-07-06 ]]
request_jul_revision=$(request_revision "$request_jul")
post 303 "/rent/$request_jul/request/correction" "request_revision=$request_jul_revision&requested_on=&consent=no&retract=yes&reason=Another+verified+entry+error"
post 303 "/rent/$request_jul/identity" 'ownership=personal&tenant_name=Fictional+request+tenant&tenant_address=Fictional+address&rental_address=Fictional+address&owner_name=Fictional+owner&owner_address=Fictional+office'
post 303 /payments "due_id=$request_jul&external_reference=REQUEST-JULY&amount=110&received_on=2024-07-05"
request_before_pdf=$(request_revision "$request_jul")
post 303 "/receipts/$request_jul" ''
[[ $(sql "SELECT requested_on IS NULL AND NOT email_agreed AND delivered_on IS NULL FROM receipt_requests WHERE due_id=$request_jul") == t ]]
post 400 "/rent/$request_jul/request/correction" "request_revision=$request_before_pdf&requested_on=2024-07-06&consent=no&reason=Stale"
post 400 "/rent/$request_jul/request" "request_revision=$request_before_pdf&requested_on=2024-07-06&consent=no&delivered_on=&channel="
post_request 303 "$request_jul" "requested_on=&consent=no&channel=paper&delivered_on=$today&signed=yes"
[[ $(sql "SELECT requested_on IS NULL AND delivered_on IS NOT NULL FROM receipt_requests WHERE due_id=$request_jul") == t ]]
[[ $(sql "SELECT count(*) FROM receipt_request_changes WHERE due_id=$request_jul") == 2 ]]
post 400 "/rent/$nov/request/correction" "request_revision=$(request_revision "$nov")&requested_on=&consent=no&retract=yes&reason=Held"
[[ $(sql "SELECT count(*) FROM receipt_request_changes WHERE due_id=$nov") == 0 ]]
echo 'Pre-issue request corrections, explicit retraction, stale forms, retirement and voluntary handover passed.'

# Correct independently confirmed partial periods without inventing rent, mode,
# deadline or current ownership. Both boundaries must be correctable.
post 303 /properties 'id=0&label=Partial+date+correction&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
clip_prop=$(sql "SELECT id FROM properties WHERE label='Partial date correction'")
clip_terms="property_id=$clip_prop&tenant_name=Fictional+date+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=5&deposit=900&rent=900&charges=60"
post 303 /leases "id=0&$clip_terms&start_on=2024-01-10&end_on=2024-01-25&tracking_mode=start"
clip_lease=$(sql "SELECT id FROM leases WHERE property_id=$clip_prop")
post 303 /partial "lease_id=$clip_lease&start=2024-01-10&end=2024-01-25&due_on=2024-01-11&rent=410&charges=37&charge_type=flat"
clip_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$clip_lease")
clip_parties='ownership=sci&tenant_name=Archived+fictional+tenant&tenant_address=Archived+postal&rental_address=Archived+flat&owner_name=Fictional+past+SCI&owner_address=Archived+owner+address'
post 303 "/rent/$clip_due/identity" "$clip_parties"
clip_before=$(sql "SELECT to_jsonb(d)-'cancelled_at' FROM rent_dues d WHERE id=$clip_due")
clip_end="id=$clip_lease&$clip_terms&start_on=2024-01-10&end_on=2024-01-20"
post 200 /leases "$clip_end"
grep -Fq 'Aucun prorata ne sera calculé automatiquement' "$tmp/response"
assert_absent 'name="final_rent"' "$tmp/response"
clip_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
[[ -n "$clip_key" ]]
[[ $(sql "SELECT end_on FROM leases WHERE id=$clip_lease") == 2024-01-25 ]]
[[ $(sql "SELECT cancelled_at IS NULL FROM rent_dues WHERE id=$clip_due") == t ]]
# Events which return the paid total to zero still invalidate the original review.
post 303 /payments "due_id=$clip_due&external_reference=CLIP-REVERSED&amount=1&received_on=2024-01-11"
clip_credit=$(sql "SELECT id FROM payments WHERE external_reference='CLIP-REVERSED'")
post 303 "/payments/$clip_credit/corrections" "due_id=$clip_due&revision=0&kind=reverse&reason=Fictional+incorrect+entry"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$clip_due") == 0 ]]
post 400 /leases "$clip_end&retire_unpaid=true&exit_key=$clip_key"
[[ $(sql "SELECT cancelled_at IS NULL FROM rent_dues WHERE id=$clip_due") == t ]]
post 200 /leases "$clip_end"
clip_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 400 /leases "$clip_end&retire_unpaid=true&exit_key=$clip_key&final_rent=123&final_charges=5&final_deadline=2024-01-11"
post 303 /leases "$clip_end&retire_unpaid=true&exit_key=$clip_key"
post 400 /leases "$clip_end&retire_unpaid=true&exit_key=$clip_key"
[[ $(sql "SELECT to_jsonb(d)-'cancelled_at' FROM rent_dues d WHERE id=$clip_due") == "$clip_before" ]]
[[ $(sql "SELECT cancelled_at IS NOT NULL FROM rent_dues WHERE id=$clip_due") == t ]]
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE property_id=$clip_prop") == 0 ]]
get 200 "/properties/$clip_prop/rent?pending=1"
grep -Fq 'Période à reconfirmer après retrait' "$tmp/response"
grep -Fq "name=\"lease_id\" value=\"$clip_lease\"" "$tmp/response"
assert_absent 'Proposition modifiable' "$tmp/response"
# Retired facts are available before reconstructing a due, even after the
# current property's owner and address change. No current-party inference.
post 303 /properties "id=$clip_prop&label=Partial+date+correction&address=Current+fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal&use_profile=false&landlord_name=Current+fictional+owner&landlord_address=Current+fictional+address"
get 200 "/leases/$clip_lease/financial-history"
for retained_fact in 'Mode des charges au retrait' 'Forfait' 'Coordonnées au retrait' 'SCI' 'Coordonnées confirmées' 'Archived fictional tenant' 'Archived postal' 'Archived flat' 'Fictional past SCI' 'Archived owner address' '11/01/2024' '410,00 €' '37,00 €'; do
    grep -Fq "$retained_fact" "$tmp/response"
done
assert_absent 'Current fictional owner' "$tmp/response"
assert_absent 'Current fictional address' "$tmp/response"
assert_absent '<form' "$tmp/response"
get 404 "/rent/$clip_due"
get 404 "/receipts/$clip_due"
[[ $(sql "SELECT to_jsonb(d)-'cancelled_at' FROM rent_dues d WHERE id=$clip_due") == "$clip_before" ]]
clip_rebuild="lease_id=$clip_lease&start=2024-01-10&end=2024-01-20&due_on=2024-01-11&rent=275&charges=21&charge_type=provisions"
clip_revision=$(sql "SELECT xmin::text FROM leases WHERE id=$clip_lease")
post 400 /partial "$clip_rebuild"
post 303 /leases "${clip_end/tenant_email=/tenant_email=fictitious%40example.invalid}"
post 400 /partial "$clip_rebuild&lease_revision=$clip_revision"
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE property_id=$clip_prop") == 0 ]]
clip_revision=$(sql "SELECT xmin::text FROM leases WHERE id=$clip_lease")
post 303 /partial "$clip_rebuild&lease_revision=$clip_revision"
post 400 /partial "$clip_rebuild&lease_revision=$clip_revision"
clip_new=$(sql "SELECT id FROM rent_dues WHERE lease_id=$clip_lease AND cancelled_at IS NULL")
[[ $(sql "SELECT period_start||'|'||period_end||'|'||rent_cents||'|'||charges_cents||'|'||charge_type||'|'||ownership||'|'||owner_name||'|'||identity_confirmed FROM rent_dues WHERE id=$clip_new") == '2024-01-10|2024-01-20|27500|2100|provisions|sci|Fictional past SCI|false' ]]
[[ $(sql "SELECT count(*) FROM payment_changes WHERE payment_id=$clip_credit AND kind='reverse'") == 1 ]]
# A second correction may clip the start. Two retired snapshots now overlap;
# their differing historical owners must not be chosen arbitrarily.
post 303 "/rent/$clip_new/identity" "${clip_parties/Fictional+past+SCI/Another+fictional+SCI}"
clip_new_before=$(sql "SELECT to_jsonb(d)-'cancelled_at' FROM rent_dues d WHERE id=$clip_new")
clip_start="id=$clip_lease&$clip_terms&start_on=2024-01-15&end_on=2024-01-20"
post 200 /leases "$clip_start"
grep -Fq 'Aucun prorata ne sera calculé automatiquement' "$tmp/response"
clip_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 303 /leases "$clip_start&retire_unpaid=true&exit_key=$clip_key"
[[ $(sql "SELECT to_jsonb(d)-'cancelled_at' FROM rent_dues d WHERE id=$clip_new") == "$clip_new_before" ]]
clip_revision=$(sql "SELECT xmin::text FROM leases WHERE id=$clip_lease")
post 400 /partial "$clip_rebuild&lease_revision=$clip_revision"
post 303 /partial "${clip_rebuild/start=2024-01-10/start=2024-01-15}&lease_revision=$clip_revision"
[[ $(sql "SELECT period_start||'|'||period_end||'|'||ownership||'|'||identity_confirmed FROM rent_dues WHERE lease_id=$clip_lease AND cancelled_at IS NULL") == '2024-01-15|2024-01-20|personal|false' ]]
get 200 "/leases/$clip_lease/financial-history"
grep -Fq '10/01/2024 – 25/01/2024' "$tmp/response"
grep -Fq '10/01/2024 – 20/01/2024' "$tmp/response"
grep -Fq 'CLIP-REVERSED' "$tmp/response"

# A historical irregular snapshot crossing months can leave a whole calendar
# gap after correction. The scheduler must not silently replace it with current terms.
post 303 /properties 'id=0&label=Cross+month+date+correction&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
cross_prop=$(sql "SELECT id FROM properties WHERE label='Cross month date correction'")
cross_terms="${clip_terms/property_id=$clip_prop/property_id=$cross_prop}"
post 303 /leases "id=0&$cross_terms&start_on=2024-01-15&end_on=2024-04-15&tracking_mode=start"
cross_lease=$(sql "SELECT id FROM leases WHERE property_id=$cross_prop")
# Deliberately model a pre-calendar-scheduler historical fixture, without credits.
sql "DELETE FROM rent_dues WHERE lease_id=$cross_lease; INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type) VALUES($cross_lease,'2024-01-15','2024-04-15','2024-01-16',65000,2100,'provisions')"
cross_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$cross_lease")
cross_edit="id=$cross_lease&$cross_terms&start_on=2024-01-15&end_on=2024-03-15"
post 200 /leases "$cross_edit"
cross_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 303 /leases "$cross_edit&retire_unpaid=true&exit_key=$cross_key"
get 200 "/properties/$cross_prop/rent?pending=1"
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE property_id=$cross_prop") == 0 ]]
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$cross_lease AND NOT partial") == 1 ]]
grep -Fq 'Du 01/02/2024 au 29/02/2024.' "$tmp/response"
get 200 /
[[ $(sql "SELECT count(*) FROM rent_ledger WHERE property_id=$cross_prop") == 0 ]]
cross_revision=$(sql "SELECT xmin::text FROM leases WHERE id=$cross_lease")
post 303 /partial "lease_id=$cross_lease&lease_revision=$cross_revision&start=2024-02-01&end=2024-02-29&due_on=2024-02-06&rent=220&charges=19&charge_type=flat"
[[ $(sql "SELECT expected FROM rent_ledger WHERE property_id=$cross_prop") == 23900 ]]
[[ $(sql "SELECT cancelled_at IS NOT NULL FROM rent_dues WHERE id=$cross_due") == t ]]

# An old unconfirmed due can have no historical charge mode or owner details.
# Model the nullable migrated row before retirement, never rewrite its archive.
post 303 /properties 'id=0&label=Unknown+archived+evidence&address=Fictional+legacy+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
unknown_archive_prop=$(sql "SELECT id FROM properties WHERE label='Unknown archived evidence'")
unknown_archive_terms="${clip_terms/property_id=$clip_prop/property_id=$unknown_archive_prop}"
post 303 /leases "id=0&$unknown_archive_terms&start_on=2024-01-10&end_on=2024-01-25&tracking_mode=start"
unknown_archive_lease=$(sql "SELECT id FROM leases WHERE property_id=$unknown_archive_prop")
post 303 /partial "lease_id=$unknown_archive_lease&start=2024-01-10&end=2024-01-25&due_on=2024-01-11&rent=410&charges=37&charge_type=flat"
unknown_archive_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$unknown_archive_lease")
sql "UPDATE rent_dues SET charge_type=NULL,owner_name=NULL,owner_address=NULL,identity_confirmed=false WHERE id=$unknown_archive_due"
unknown_archive_before=$(sql "SELECT to_jsonb(d)-'cancelled_at' FROM rent_dues d WHERE id=$unknown_archive_due")
unknown_archive_edit="id=$unknown_archive_lease&$unknown_archive_terms&start_on=2024-01-10&end_on=2024-01-20"
post 200 /leases "$unknown_archive_edit"
unknown_archive_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 303 /leases "$unknown_archive_edit&retire_unpaid=true&exit_key=$unknown_archive_key"
get 200 "/leases/$unknown_archive_lease/financial-history"
grep -Fq 'Mode historique non renseigné' "$tmp/response"
grep -Fq 'Coordonnées non confirmées' "$tmp/response"
grep -Fq '<dt>Bailleur</dt><dd>Non renseigné</dd>' "$tmp/response"
grep -Fq '<dt>Adresse du bailleur</dt><dd>Non renseigné</dd>' "$tmp/response"
assert_absent 'Coordonnées confirmées' "$tmp/response"
[[ $(sql "SELECT to_jsonb(d)-'cancelled_at' FROM rent_dues d WHERE id=$unknown_archive_due") == "$unknown_archive_before" ]]
[[ $(sql "SELECT cancelled_at IS NOT NULL FROM rent_dues WHERE id=$unknown_archive_due") == t ]]

# Even when a corrected interval starts on the actual business day, the
# snapshot trigger must not silently confirm today's ownership on a rebuilt due.
post 303 /properties 'id=0&label=Today+date+correction&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
today_prop=$(sql "SELECT id FROM properties WHERE label='Today date correction'")
today_terms="${clip_terms/property_id=$clip_prop/property_id=$today_prop}"
clip_today=$(sql 'SELECT current_date')
clip_yesterday=$(sql "SELECT '$clip_today'::date-1")
clip_future=$(sql "SELECT '$clip_today'::date+2")
post 303 /leases "id=0&$today_terms&start_on=$clip_yesterday&end_on=$clip_future&tracking_mode=start"
today_lease=$(sql "SELECT id FROM leases WHERE property_id=$today_prop")
sql "DELETE FROM rent_dues WHERE lease_id=$today_lease; INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type) VALUES($today_lease,'$clip_yesterday','$clip_future','$clip_yesterday',10000,500,'provisions')"
today_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$today_lease")
post 303 "/rent/$today_due/identity" "$clip_parties"
today_edit="id=$today_lease&$today_terms&start_on=$clip_today&end_on=$clip_future"
post 200 /leases "$today_edit"
today_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 303 /leases "$today_edit&retire_unpaid=true&exit_key=$today_key"
today_revision=$(sql "SELECT xmin::text FROM leases WHERE id=$today_lease")
today_gap_end=$(sql "SELECT period_end FROM pending_periods WHERE lease_id=$today_lease AND period_start='$clip_today'")
[[ -n "$today_gap_end" ]]
post 303 /partial "lease_id=$today_lease&lease_revision=$today_revision&start=$clip_today&end=$today_gap_end&due_on=$clip_today&rent=100&charges=0&charge_type=provisions"
[[ $(sql "SELECT ownership||'|'||owner_name||'|'||identity_confirmed FROM rent_dues WHERE lease_id=$today_lease AND cancelled_at IS NULL") == 'sci|Fictional past SCI|false' ]]

# A correct date change must not bypass a valid receipt request, received
# credit or archived PDF even if the historical period is irregular.
for protected_kind in request credit receipt; do
  post 303 /properties "id=0&label=Protected+$protected_kind+partial&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal"
  protected_prop=$(sql "SELECT id FROM properties WHERE label='Protected $protected_kind partial'")
  protected_terms="${clip_terms/property_id=$clip_prop/property_id=$protected_prop}"
  post 303 /leases "id=0&$protected_terms&start_on=2024-01-10&end_on=2024-01-25&tracking_mode=start"
  protected_lease=$(sql "SELECT id FROM leases WHERE property_id=$protected_prop")
  post 303 /partial "lease_id=$protected_lease&start=2024-01-10&end=2024-01-25&due_on=2024-01-11&rent=100&charges=0&charge_type=provisions"
  protected_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$protected_lease")
  post 303 "/rent/$protected_due/identity" "$clip_parties"
  protected_edit="id=$protected_lease&$protected_terms&start_on=2024-01-10&end_on=2024-01-20"
  post 200 /leases "$protected_edit"
  protected_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
  if [[ "$protected_kind" == request ]]; then
    post_request 303 "$protected_due" 'requested_on=2024-01-11&consent=no&delivered_on=&channel='
  else
    post 303 /payments "due_id=$protected_due&external_reference=CLIP-$protected_kind&amount=100&received_on=2024-01-11"
    if [[ "$protected_kind" == receipt ]]; then
      post 303 "/receipts/$protected_due?version=$(due_version "$protected_due")" ''
    fi
  fi
  post 400 /leases "$protected_edit&retire_unpaid=true&exit_key=$protected_key"
  grep -Fq 'Régularisation nécessaire' "$tmp/response"
  [[ $(sql "SELECT cancelled_at IS NULL AND NOT reconciliation_required FROM rent_dues WHERE id=$protected_due") == t ]]
  [[ $(sql "SELECT end_on FROM leases WHERE id=$protected_lease") == 2024-01-25 ]]
  if [[ "$protected_kind" == request ]]; then
    # The request returned to its prior absent state, but its correction must
    # invalidate the pre-request exit review. Preserve the audit on the retired
    # snapshot, and require a fresh exact financial-period confirmation.
    post 303 "/rent/$protected_due/request/correction" "request_revision=$(request_revision "$protected_due")&requested_on=&consent=no&retract=yes&reason=Fictional+partial+request+entry+error"
    [[ $(sql "SELECT requested_on IS NULL FROM receipt_requests WHERE due_id=$protected_due") == t ]]
    post 400 /leases "$protected_edit&retire_unpaid=true&exit_key=$protected_key"
    [[ $(sql "SELECT cancelled_at IS NULL AND NOT reconciliation_required FROM rent_dues WHERE id=$protected_due") == t ]]
    post 200 /leases "$protected_edit"
    protected_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
    grep -Fq 'Aucun prorata ne sera calculé automatiquement' "$tmp/response"
    post 303 /leases "$protected_edit&retire_unpaid=true&exit_key=$protected_key"
    [[ $(sql "SELECT cancelled_at IS NOT NULL AND NOT reconciliation_required FROM rent_dues WHERE id=$protected_due") == t ]]
    get 200 "/properties/$protected_prop/rent?pending=1"
    grep -Fq 'Période à reconfirmer après retrait' "$tmp/response"
    protected_revision=$(sql "SELECT xmin::text FROM leases WHERE id=$protected_lease")
    protected_partial="lease_id=$protected_lease&start=2024-01-10&end=2024-01-20&due_on=2024-01-11&rent=70&charges=5&charge_type=provisions"
    post 400 /partial "$protected_partial"
    post 303 /partial "$protected_partial&lease_revision=$protected_revision"
    [[ $(sql "SELECT count(*) FROM rent_ledger WHERE property_id=$protected_prop AND expected=7500 AND paid=0") == 1 ]]
    [[ $(sql "SELECT count(*) FROM receipt_request_changes WHERE due_id=$protected_due AND old_requested_on='2024-01-11' AND new_requested_on IS NULL") == 1 ]]
    get 200 "/leases/$protected_lease/financial-history"
    grep -Fq 'Rectification de la demande de quittance' "$tmp/response"
    grep -Fq 'Fictional partial request entry error' "$tmp/response"
  fi
  if [[ "$protected_kind" == receipt ]]; then
    protected_key=$(sed -n 's/.*name="exit_key" value="\([^"]*\)".*/\1/p' "$tmp/response")
    post 303 /leases "$protected_edit&confirm_reconciliation=true&exit_key=$protected_key"
    [[ $(sql "SELECT cancelled_at IS NULL AND reconciliation_required FROM rent_dues WHERE id=$protected_due") == t ]]
    post 400 /leases "${protected_edit/end_on=2024-01-20/end_on=2024-01-19}"
    [[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$protected_due") == 1 ]]
  fi
done

echo 'Clipped unpaid historical periods can be retired and reconfirmed without invented amounts; protected periods remain protected.'

# Deposit constitution is a different fact from prospective schedule changes.
post 303 /properties 'id=0&label=Deposit+basis+fixture&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
deposit_prop=$(sql "SELECT id FROM properties WHERE label='Deposit basis fixture'")
deposit_month=$(sql "SELECT date_trunc('month',current_date)::date")
deposit_next_month=$(sql "SELECT (date_trunc('month',current_date)+interval '1 month')::date")
deposit_terms="property_id=$deposit_prop&tenant_name=Fictional+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=5&advance_months=1&deposit=900&rent=900&charges=60&start_on=$deposit_month&end_on="
post 400 /leases "id=0&${deposit_terms/deposit=900/deposit=900.01}"
grep -Fq 'Dépôt excessif' "$tmp/response"
post 303 /leases "id=0&$deposit_terms"
deposit_lease=$(sql "SELECT id FROM leases WHERE property_id=$deposit_prop")
[[ $(sql "SELECT deposit_basis_rent_cents||'|'||deposit_basis_kind||'|'||deposit_basis_advance_months FROM leases WHERE id=$deposit_lease") == '90000|empty|1' ]]
deposit_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$deposit_lease AND period_start='$deposit_month'")
deposit_original=$(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE id=$deposit_due")
deposit_decrease="id=$deposit_lease&${deposit_terms/rent=900/rent=850}&terms_effective_on=$deposit_next_month"
post 303 /leases "$deposit_decrease"
[[ $(sql "SELECT rent_cents||'|'||deposit_cents||'|'||deposit_basis_rent_cents FROM leases WHERE id=$deposit_lease") == '85000|90000|90000' ]]
[[ $(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE id=$deposit_due") == "$deposit_original" ]]
[[ $(sql "SELECT rent_cents FROM lease_term_history WHERE lease_id=$deposit_lease AND valid_until='$deposit_next_month'") == 90000 ]]
get 200 "/leases/$deposit_lease/review"
grep -Fq "Loyer hors charges d’origine déclaré pour le dépôt : 900,00 €" "$tmp/response"
assert_absent 'Dépôt excessif' "$tmp/response"
# An operator cannot silently overwrite the recorded basis even with a
# current row version, or apply a new regime to enlarge the original cap.
post 400 /leases "$deposit_decrease&deposit_basis_rent=1000&deposit_basis_kind=empty&deposit_basis_advance=1"
grep -Fq "conditions d’origine du dépôt sont déjà enregistrées" "$tmp/response"
post 400 /leases "${deposit_decrease/deposit=900/deposit=900.01}&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1&correct_deposit_basis=yes&deposit_basis_correction_reason=Fictional+contract"
grep -Fq 'Dépôt excessif' "$tmp/response"
post 400 /leases "${deposit_decrease/kind=empty/kind=furnished}&deposit_basis_rent=900&deposit_basis_kind=furnished&deposit_basis_advance=1"
[[ $(sql "SELECT deposit_cents FROM leases WHERE id=$deposit_lease") == 90000 ]]

post 303 /properties 'id=0&label=Deposit+increase+fixture&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
deposit_up_prop=$(sql "SELECT id FROM properties WHERE label='Deposit increase fixture'")
deposit_up_terms="${deposit_terms/property_id=$deposit_prop/property_id=$deposit_up_prop}"
post 303 /leases "id=0&$deposit_up_terms"
deposit_up_lease=$(sql "SELECT id FROM leases WHERE property_id=$deposit_up_prop")
deposit_increase="id=$deposit_up_lease&${deposit_up_terms/rent=900/rent=1000}&terms_effective_on=$deposit_next_month"
post 303 /leases "$deposit_increase"
post 400 /leases "${deposit_increase/deposit=900/deposit=950}&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1&correct_deposit_basis=yes&deposit_basis_correction_reason=Fictional+contract"
grep -Fq 'Dépôt excessif' "$tmp/response"
post 400 /leases "${deposit_increase/kind=empty/kind=furnished}"'&deposit_basis_rent=900&deposit_basis_kind=furnished&deposit_basis_advance=1'
deposit_type_change="${deposit_increase/kind=empty/kind=furnished}"
post 303 /leases "$deposit_type_change"
post 400 /leases "${deposit_type_change/deposit=900/deposit=950}&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1&correct_deposit_basis=yes&deposit_basis_correction_reason=Fictional+contract"
grep -Fq 'Dépôt excessif' "$tmp/response"
[[ $(sql "SELECT kind||'|'||deposit_basis_kind||'|'||rent_cents||'|'||deposit_cents FROM leases WHERE id=$deposit_up_lease") == 'furnished|empty|100000|90000' ]]

# A genuine legacy row provides no proof of the initial contractual basis.
sql "UPDATE leases SET deposit_basis_rent_cents=NULL,deposit_basis_kind=NULL,deposit_basis_advance_months=NULL WHERE id=$deposit_lease"
post 303 /leases "$deposit_decrease"
[[ $(sql "SELECT deposit_basis_rent_cents IS NULL FROM leases WHERE id=$deposit_lease") == t ]]
get 200 "/leases/$deposit_lease/review"
grep -Fq "Conditions d’origine du dépôt ou montant à vérifier" "$tmp/response"
assert_absent 'Dépôt excessif' "$tmp/response"
post 400 /leases "${deposit_decrease/deposit=900/deposit=885}"
post 400 /leases "${deposit_decrease/deposit=900/deposit=910}&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1&correct_deposit_basis=yes&deposit_basis_correction_reason=Fictional+contract"
post 400 /leases "${deposit_decrease/deposit=900/deposit=885}&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1"
post 400 /leases "${deposit_decrease/deposit=900/deposit=885}&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1&correct_deposit_basis=yes"
post 400 /leases "${deposit_decrease/deposit=900/deposit=885}&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1&correct_deposit_basis=yes&deposit_basis_correction_reason=++"
# Proposed other regime cannot bypass unknown original evidence.
post 400 /leases "${deposit_decrease/kind=empty/kind=other}&deposit_basis_correction_reason=Manual+review&correct_deposit_basis=yes"
legacy_other="${deposit_decrease/kind=empty/kind=other}"
post 400 /leases "${legacy_other/deposit=900/deposit=885}"
post 400 /leases "${legacy_other/deposit=900/deposit=885}&correct_deposit_basis=yes&deposit_basis_correction_reason=Manual+review"
post 303 /leases "${deposit_decrease/deposit=900/deposit=885}&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1&correct_deposit_basis=yes&deposit_basis_correction_reason=Fictional+contract+verified"
[[ $(sql "SELECT deposit_cents||'|'||deposit_basis_rent_cents||'|'||deposit_basis_kind||'|'||deposit_basis_advance_months FROM leases WHERE id=$deposit_lease") == '88500|90000|empty|1' ]]
# An omitted or explicitly blank advance schedule remains unknown. Reject
# amounts that exceed even the upper bound; record the original facts as given.
for unknown_kind in empty furnished; do
  unknown_cap=50101
  unknown_field=''
  if [[ "$unknown_kind" == furnished ]]; then
    unknown_cap=100202
    unknown_field='&advance_months='
  fi
  unknown_amount=$(printf '%d.%02d' "$((unknown_cap / 100))" "$((unknown_cap % 100))")
  unknown_over=$((unknown_cap + 1))
  unknown_over_amount=$(printf '%d.%02d' "$((unknown_over / 100))" "$((unknown_over % 100))")
  post 303 /properties "id=0&label=Unknown+deposit+advance+$unknown_kind&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal"
  unknown_prop=$(sql "SELECT id FROM properties WHERE label='Unknown deposit advance $unknown_kind'")
  unknown_terms="property_id=$unknown_prop&tenant_name=Fictional+unknown+advance&tenant_email=&kind=$unknown_kind&charge_type=provisions&due_day=5&rent=501.01&charges=60&deposit=$unknown_amount&start_on=2024-01-01&end_on=2024-01-31&tracking_mode=start"
  post 400 /leases "id=0&${unknown_terms/deposit=$unknown_amount/deposit=$unknown_over_amount}$unknown_field"
  grep -Fq 'Dépôt excessif' "$tmp/response"
  [[ $(sql "SELECT count(*) FROM leases WHERE property_id=$unknown_prop") == 0 ]]
  post 303 /leases "id=0&$unknown_terms$unknown_field"
  unknown_lease=$(sql "SELECT id FROM leases WHERE property_id=$unknown_prop")
  [[ $(sql "SELECT advance_months IS NULL AND deposit_basis_advance_months IS NULL AND deposit_basis_rent_cents=50101 AND deposit_basis_kind='$unknown_kind' AND deposit_cents=$unknown_cap FROM leases WHERE id=$unknown_lease") == t ]]
  unknown_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$unknown_lease AND period_start='2024-01-01'")
  unknown_due_snapshot=$(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE id=$unknown_due")
  [[ -n "$unknown_due_snapshot" ]]
  get 200 "/leases/$unknown_lease/review"
  grep -Fq "Régime ou périodicité d’origine à vérifier pour confirmer le plafond du dépôt." "$tmp/response"
  grep -Fq 'Périodicité de paiement à vérifier.' "$tmp/response"
  assert_absent 'Dépôt excessif' "$tmp/response"

  # The tracking choice is creation-only; current advance terms are not
  # evidence of the original frequency.
  unknown_edit="${unknown_terms%&tracking_mode=start}"
  post 303 /leases "id=$unknown_lease&$unknown_edit&advance_months=2"
  [[ $(sql "SELECT advance_months=2 AND deposit_basis_advance_months IS NULL FROM leases WHERE id=$unknown_lease") == t ]]
  get 200 "/leases/$unknown_lease/review"
  grep -Fq "Régime ou périodicité d’origine à vérifier pour confirmer le plafond du dépôt." "$tmp/response"
  assert_absent 'Périodicité de paiement à vérifier.' "$tmp/response"
  assert_absent 'Dépôt excessif' "$tmp/response"

  # Explicit original evidence may reveal a historical excess. Preserve the
  # recorded contractual amount and immutable due; the review flags the excess.
  post 303 /leases "id=$unknown_lease&$unknown_edit&advance_months=2&deposit_basis_rent=501.01&deposit_basis_kind=$unknown_kind&deposit_basis_advance=3"
  [[ $(sql "SELECT advance_months=2 AND deposit_basis_advance_months=3 AND deposit_cents=$unknown_cap FROM leases WHERE id=$unknown_lease") == t ]]
  [[ $(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE id=$unknown_due") == "$unknown_due_snapshot" ]]
  get 200 "/leases/$unknown_lease/review"
  grep -Fq 'Dépôt excessif' "$tmp/response"
  assert_absent "Régime ou périodicité d’origine à vérifier pour confirmer le plafond du dépôt." "$tmp/response"
done

# A future, unsigned plan is not a signed deposit. Initial corrections may
# revalidate and adjust both amounts without creating obsolete financial history.
post 303 /properties 'id=0&label=Unsigned+deposit+plan&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
plan_prop=$(sql "SELECT id FROM properties WHERE label='Unsigned deposit plan'")
plan_terms="${deposit_terms/property_id=$deposit_prop/property_id=$plan_prop}"
plan_terms="${plan_terms/start_on=$deposit_month/start_on=$deposit_next_month}"
post 303 /leases "id=0&$plan_terms"
plan_lease=$(sql "SELECT id FROM leases WHERE property_id=$plan_prop")
[[ $(sql "SELECT deposit_basis_provisional FROM leases WHERE id=$plan_lease") == t ]]
deposit_signed_today=$(sql 'SELECT current_date')
plan_before_signature=$(sql "SELECT to_jsonb(l) FROM leases l WHERE id=$plan_lease")
# An unsigned ordinary monthly plan cannot be signed by declaring a
# contradictory original special regime or advance frequency.
post 400 /leases "id=$plan_lease&${plan_terms/deposit=900/deposit=5000}&signed_on=$deposit_signed_today&deposit_basis_rent=900&deposit_basis_kind=other&deposit_basis_advance=1"
grep -Fq 'le type et la périodicité' "$tmp/response"
post 400 /leases "id=$plan_lease&${plan_terms/advance_months=1/advance_months=3}&signed_on=$deposit_signed_today&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1"
grep -Fq 'le type et la périodicité' "$tmp/response"
[[ $(sql "SELECT to_jsonb(l) FROM leases l WHERE id=$plan_lease") == "$plan_before_signature" ]]
[[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$plan_lease") == 0 ]]
[[ $(sql "SELECT count(*) FROM lease_deposit_basis_changes WHERE lease_id=$plan_lease") == 0 ]]
post 400 /leases "id=$plan_lease&${plan_terms/rent=900/rent=850}"
grep -Fq 'Dépôt excessif' "$tmp/response"
plan_edit="${plan_terms/rent=900/rent=850}"
plan_edit="${plan_edit/deposit=900/deposit=850}"
post 303 /leases "id=$plan_lease&$plan_edit"
[[ $(sql "SELECT rent_cents||'|'||deposit_cents||'|'||deposit_basis_rent_cents||'|'||deposit_basis_provisional FROM leases WHERE id=$plan_lease") == '85000|85000|85000|true' ]]
[[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$plan_lease") == 0 ]]
plan_edit2="${plan_edit/rent=850/rent=825}"
plan_edit2="${plan_edit2/deposit=850/deposit=825}"
post 303 /leases "id=$plan_lease&$plan_edit2"
[[ $(sql "SELECT rent_cents||'|'||deposit_cents||'|'||deposit_basis_rent_cents FROM leases WHERE id=$plan_lease") == '82500|82500|82500' ]]
deposit_signed_today=$(sql 'SELECT current_date')
# Actual signature closes the proposal; subsequent legitimate rent amendments
# no longer force historical deposit changes.
sign_and_amend="id=$plan_lease&${plan_edit2/rent=825/rent=800}&signed_on=$deposit_signed_today&terms_effective_on=$deposit_next_month"
post 400 /leases "$sign_and_amend"
grep -Fq 'Pour confirmer la signature' "$tmp/response"
[[ $(sql "SELECT deposit_basis_provisional AND signed_on IS NULL FROM leases WHERE id=$plan_lease") == t ]]
post 303 /leases "$sign_and_amend&deposit_basis_rent=825&deposit_basis_kind=empty&deposit_basis_advance=1"
[[ $(sql "SELECT deposit_basis_provisional FROM leases WHERE id=$plan_lease") == f ]]
[[ $(sql "SELECT rent_cents||'|'||deposit_cents||'|'||deposit_basis_rent_cents FROM leases WHERE id=$plan_lease") == '80000|82500|82500' ]]
[[ $(sql "SELECT rent_cents FROM lease_term_history WHERE lease_id=$plan_lease AND valid_until='$deposit_next_month'") == 82500 ]]
# A future lease signed before its start has a non-provisional deposit basis
# from creation and must preserve it during a subsequent rent amendment.
post 303 /properties 'id=0&label=Signed+deposit+plan&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
signed_prop=$(sql "SELECT id FROM properties WHERE label='Signed deposit plan'")
signed_terms="${plan_terms/property_id=$plan_prop/property_id=$signed_prop}&signed_on=$deposit_signed_today"
post 303 /leases "id=0&$signed_terms"
signed_lease=$(sql "SELECT id FROM leases WHERE property_id=$signed_prop")
[[ $(sql "SELECT deposit_basis_provisional FROM leases WHERE id=$signed_lease") == f ]]
post 303 /leases "id=$signed_lease&${signed_terms/rent=900/rent=850}&terms_effective_on=$deposit_next_month"
[[ $(sql "SELECT rent_cents||'|'||deposit_cents||'|'||deposit_basis_rent_cents FROM leases WHERE id=$signed_lease") == '85000|90000|90000' ]]
# A later effective amendment (after start), whether submitted at signature
# or already scheduled, cannot establish the latest rent as the original.
deposit_later_month=$(sql "SELECT (date_trunc('month',current_date)+interval '2 months')::date")
for scheduled_first in no yes; do
  post 303 /properties "id=0&label=Later+deposit+plan+$scheduled_first&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal"
  later_prop=$(sql "SELECT id FROM properties WHERE label='Later deposit plan $scheduled_first'")
  later_terms="${plan_terms/property_id=$plan_prop/property_id=$later_prop}"
  post 303 /leases "id=0&$later_terms"
  later_lease=$(sql "SELECT id FROM leases WHERE property_id=$later_prop")
  later_amendment="id=$later_lease&${later_terms/rent=900/rent=1000}&terms_effective_on=$deposit_later_month"
  if [[ "$scheduled_first" == yes ]]; then
    post 303 /leases "$later_amendment"
    [[ $(sql "SELECT rent_cents||'|'||deposit_basis_rent_cents||'|'||deposit_basis_provisional FROM leases WHERE id=$later_lease") == '100000|90000|true' ]]
    later_amendment="id=$later_lease&${later_terms/rent=900/rent=1000}"
  fi
  later_before=$(sql "SELECT to_jsonb(l) FROM leases l WHERE id=$later_lease")
  later_history=$(sql "SELECT coalesce(jsonb_agg(to_jsonb(h) ORDER BY valid_until),'[]') FROM lease_term_history h WHERE lease_id=$later_lease")
  post 400 /leases "${later_amendment/deposit=900/deposit=1000}&signed_on=$deposit_signed_today&deposit_basis_rent=1000&deposit_basis_kind=empty&deposit_basis_advance=1"
  grep -Fq 'Confirmez' "$tmp/response"
  [[ $(sql "SELECT to_jsonb(l) FROM leases l WHERE id=$later_lease") == "$later_before" ]]
  [[ $(sql "SELECT coalesce(jsonb_agg(to_jsonb(h) ORDER BY valid_until),'[]') FROM lease_term_history h WHERE lease_id=$later_lease") == "$later_history" ]]
  post 303 /leases "$later_amendment&signed_on=$deposit_signed_today&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1"
  [[ $(sql "SELECT rent_cents||'|'||deposit_basis_rent_cents||'|'||deposit_basis_provisional||'|'||deposit_cents FROM leases WHERE id=$later_lease") == '100000|90000|false|90000' ]]
  [[ $(sql "SELECT rent_cents FROM lease_term_history WHERE lease_id=$later_lease AND valid_until='$deposit_later_month'") == 90000 ]]
done
# Conversely, the first signed terms may genuinely differ from an unsigned
# proposal when an initial rewrite has no earlier financial history.
post 303 /properties 'id=0&label=First+signed+deposit+plan&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
first_prop=$(sql "SELECT id FROM properties WHERE label='First signed deposit plan'")
first_terms="${plan_terms/property_id=$plan_prop/property_id=$first_prop}"
post 303 /leases "id=0&$first_terms"
first_lease=$(sql "SELECT id FROM leases WHERE property_id=$first_prop")
first_sign="${first_terms/rent=900/rent=850}"
first_sign="${first_sign/deposit=900/deposit=850}"
post 303 /leases "id=$first_lease&$first_sign&signed_on=$deposit_signed_today&deposit_basis_rent=850&deposit_basis_kind=empty&deposit_basis_advance=1"
[[ $(sql "SELECT rent_cents||'|'||deposit_basis_rent_cents||'|'||deposit_basis_provisional||'|'||deposit_cents FROM leases WHERE id=$first_lease") == '85000|85000|false|85000' ]]
[[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$first_lease") == 0 ]]
# The passage of a proposed signature date is not evidence that the lease
# was actually signed. Model that clock boundary on the fictional row.
post 303 /properties 'id=0&label=Proposed+signature+fixture&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
proposed_prop=$(sql "SELECT id FROM properties WHERE label='Proposed signature fixture'")
proposed_terms="${plan_terms/property_id=$plan_prop/property_id=$proposed_prop}"
proposed_signature=$(sql 'SELECT current_date+1')
post 303 /leases "id=0&$proposed_terms&signed_on=$proposed_signature"
proposed_lease=$(sql "SELECT id FROM leases WHERE property_id=$proposed_prop")
[[ $(sql "SELECT deposit_basis_provisional FROM leases WHERE id=$proposed_lease") == t ]]
sql "UPDATE leases SET signed_on='$deposit_signed_today' WHERE id=$proposed_lease"
get 200 "/leases/$proposed_lease/review"
grep -Fq 'signature non confirmée' "$tmp/response"
post 400 /leases "id=$proposed_lease&$proposed_terms&signed_on=$deposit_signed_today"
grep -Fq 'Pour confirmer la signature' "$tmp/response"
proposed_correction="${proposed_terms/rent=900/rent=850}"
proposed_correction="${proposed_correction/deposit=900/deposit=850}"
post 303 /leases "id=$proposed_lease&$proposed_correction&signed_on="
[[ $(sql "SELECT rent_cents||'|'||deposit_basis_rent_cents||'|'||deposit_basis_provisional||'|'||(signed_on IS NULL) FROM leases WHERE id=$proposed_lease") == '85000|85000|true|true' ]]
[[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$proposed_lease") == 0 ]]
echo 'Prospective rent amendments preserve original deposit terms while future unsigned plans remain editable.'

# A factual error in the original regime and amount must be correctable
# without rewriting settled rent or a separately verified deposit movement.
post 303 /properties 'id=0&label=Deposit+correction+fixture&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
correct_prop=$(sql "SELECT id FROM properties WHERE label='Deposit correction fixture'")
correct_terms="property_id=$correct_prop&tenant_name=Fictional+deposit+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=5&advance_months=1&deposit=900&rent=900&charges=60&start_on=2024-01-01&end_on=2024-01-31&signed_on=2023-12-01"
post 303 /leases "id=0&$correct_terms&tracking_mode=start"
correct_lease=$(sql "SELECT id FROM leases WHERE property_id=$correct_prop")
correct_base="id=$correct_lease&$correct_terms&keys_returned_on=2024-01-31"
post 303 /leases "$correct_base"
correct_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$correct_lease")
post 303 "/rent/$correct_due/identity" 'ownership=personal&tenant_name=Fictional+deposit+tenant&tenant_address=Fictional+address&rental_address=Fictional+flat&owner_name=Fictional+landlord&owner_address=Fictional+address'
post 303 /payments "due_id=$correct_due&external_reference=DEPOSIT-CORRECTION-PAID&amount=960&received_on=2024-01-05"
post 303 "/receipts/$correct_due" ''
get 200 "/receipts/$correct_due"
cp "$tmp/response" "$tmp/deposit-before.pdf"
post_review 303 "/leases/$correct_lease/review" 'revision=0&lease_keys_on=2024-01-31&same=yes&received=900&deductions=0&deposit_state=returned&deposit_returned_on=2024-02-02&deposit_returned_amount=900&deposit_reference=Fictional+transfer'
correct_facts_before=$(sql "SELECT to_jsonb(r) FROM lease_reviews r WHERE lease_id=$correct_lease")
correct_payment_before=$(sql "SELECT to_jsonb(p) FROM payments p WHERE due_id=$correct_due")
correct_due_before=$(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE id=$correct_due")
correct_old_version=$(sql "SELECT xmin::text FROM leases WHERE id=$correct_lease")
correct_new="${correct_base/kind=empty/kind=furnished}"
correct_new="${correct_new/deposit=900/deposit=1800}"
correct_basis='deposit_basis_rent=900&deposit_basis_kind=furnished&deposit_basis_advance=1'
post 400 /leases "$correct_new&$correct_basis&lease_version=$correct_old_version"
post 400 /leases "$correct_new&$correct_basis&lease_version=$correct_old_version&correct_deposit_basis=yes"
post 400 /leases "$correct_new&$correct_basis&lease_version=$correct_old_version&deposit_basis_correction_reason=Missing+confirmation"
[[ $(sql "SELECT count(*) FROM lease_deposit_basis_changes WHERE lease_id=$correct_lease") == 0 ]]
correct_payload="$correct_new&$correct_basis&lease_version=$correct_old_version&correct_deposit_basis=yes&deposit_basis_correction_reason=Original+signed+contract+verified"
post 303 /leases "$correct_payload"
[[ $(sql "SELECT deposit_cents||'|'||deposit_basis_kind FROM leases WHERE id=$correct_lease") == '180000|furnished' ]]
[[ $(sql "SELECT old_deposit_cents||'|'||old_kind||'|'||new_deposit_cents||'|'||new_kind||'|'||reason FROM lease_deposit_basis_changes WHERE lease_id=$correct_lease") == '90000|empty|180000|furnished|Original signed contract verified' ]]
get 200 "/leases/$correct_lease/review"
grep -Fq 'Historique des rectifications du dépôt contractuel' "$tmp/response"
grep -Fq 'Original signed contract verified' "$tmp/response"
grep -Fq 'Le dépôt contractuel et le montant réellement reçu déclaré diffèrent' "$tmp/response"
grep -Fq 'Restitution intégrale déclarée effectuée le 02/02/2024' "$tmp/response"
[[ $(sql "SELECT to_jsonb(r) FROM lease_reviews r WHERE lease_id=$correct_lease") == "$correct_facts_before" ]]
[[ $(sql "SELECT to_jsonb(p) FROM payments p WHERE due_id=$correct_due") == "$correct_payment_before" ]]
[[ $(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE id=$correct_due") == "$correct_due_before" ]]
get 200 "/receipts/$correct_due"
cmp "$tmp/deposit-before.pdf" "$tmp/response"
post 400 /leases "$correct_payload"
# ABA: restore old declaration through a new reasoned event, then attempt the
# first stale form against identical visible facts. The row version still differs.
post 303 /leases "$correct_base&deposit_basis_rent=900&deposit_basis_kind=empty&deposit_basis_advance=1&correct_deposit_basis=yes&deposit_basis_correction_reason=Fictional+retraction"
post 400 /leases "$correct_payload"
[[ $(sql "SELECT count(*) FROM lease_deposit_basis_changes WHERE lease_id=$correct_lease") == 2 ]]
post 303 /leases "$correct_new&$correct_basis&correct_deposit_basis=yes&deposit_basis_correction_reason=Final+factual+verification"
[[ $(sql "SELECT count(*) FROM lease_deposit_basis_changes WHERE lease_id=$correct_lease") == 3 ]]
[[ $(sql "SELECT to_jsonb(r) FROM lease_reviews r WHERE lease_id=$correct_lease") == "$correct_facts_before" ]]
# A subsequent special-regime review still shows the recorded cash facts
# and contractual discrepancy without assigning an ordinary legal deadline.
post 303 /leases "${correct_new/kind=furnished/kind=other}"
get 200 "/leases/$correct_lease/review"
grep -Fq 'Vérification manuelle nécessaire' "$tmp/response"
grep -Fq 'Dépôt contractuel déclaré : 1800,00 €' "$tmp/response"
grep -Fq 'Montant reçu déclaré précédemment : 900,00 €' "$tmp/response"
grep -Fq 'Montant de restitution déclaré précédemment : 900,00 €' "$tmp/response"
grep -Fq 'Date de restitution déclarée précédemment : 02/02/2024' "$tmp/response"
grep -Fq 'Le dépôt contractuel et le montant réellement reçu déclaré diffèrent' "$tmp/response"
grep -Fq 'Final factual verification' "$tmp/response"
assert_absent 'Date limite ordinaire' "$tmp/response"
assert_absent 'Dépôt excessif' "$tmp/response"
[[ $(sql "SELECT to_jsonb(r) FROM lease_reviews r WHERE lease_id=$correct_lease") == "$correct_facts_before" ]]
# Even an explicit correction reason cannot turn the manual view into a
# writable review or replace the independently recorded completed repayment.
manual_returned_revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$correct_lease")
assert_absent 'Enregistrer le contrôle' "$tmp/response"
post_review 400 "/leases/$correct_lease/review" "revision=$manual_returned_revision&lease_keys_on=2024-01-31&deposit_correction_reason=Fictional+attempt"
grep -Fq 'Ce régime nécessite une vérification manuelle. Aucun contrôle ne peut être enregistré.' "$tmp/response"
grep -Fq 'Montant de restitution déclaré précédemment : 900,00 €' "$tmp/response"
assert_absent 'Enregistrer le contrôle' "$tmp/response"
[[ $(sql "SELECT to_jsonb(r) FROM lease_reviews r WHERE lease_id=$correct_lease") == "$correct_facts_before" ]]

# A supported, verified pending deposit becomes manual on reclassification.
# Directly submitting the manual page's hidden controls must not append an
# empty review that hides the factual receipt and pending state when returning
# to the ordinary regime. Ordinary explicit clearing remains permitted.
post 303 /properties 'id=0&label=Manual+review+fixture&address=Fictional+address&kind=Studio&rooms=1&surface=30&ownership=personal'
manual_prop=$(sql "SELECT id FROM properties WHERE label='Manual review fixture'")
manual_terms="property_id=$manual_prop&tenant_name=Fictional+manual+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=5&advance_months=1&deposit=900&rent=900&charges=60&start_on=2024-01-01&end_on=2024-01-31&signed_on=2023-12-01"
post 303 /leases "id=0&$manual_terms&tracking_mode=start"
manual_lease=$(sql "SELECT id FROM leases WHERE property_id=$manual_prop")
manual_edit="id=$manual_lease&$manual_terms&keys_returned_on=2024-01-31"
post 303 /leases "$manual_edit"
post_review 303 "/leases/$manual_lease/review" 'revision=0&lease_keys_on=2024-01-31&leaving=yes&same=yes&received=900&deductions=0&deposit_state=pending'
manual_review=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$manual_lease")
manual_facts=$(sql "SELECT to_jsonb(r) FROM lease_reviews r WHERE id=$manual_review")
manual_due=$(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE lease_id=$manual_lease")
get 200 /
grep -Fq 'Dépôt à restituer · Manual review fixture' "$tmp/response"
post 303 /leases "${manual_edit/kind=empty/kind=other}"
get 200 "/leases/$manual_lease/review"
grep -Fq 'Vérification manuelle nécessaire' "$tmp/response"
grep -Fq 'Montant reçu déclaré précédemment : 900,00 €' "$tmp/response"
assert_absent 'Enregistrer le contrôle' "$tmp/response"
post_review 400 "/leases/$manual_lease/review" "revision=$manual_review&lease_keys_on=2024-01-31"
grep -Fq 'Ce régime nécessite une vérification manuelle. Aucun contrôle ne peut être enregistré.' "$tmp/response"
grep -Fq 'Montant reçu déclaré précédemment : 900,00 €' "$tmp/response"
assert_absent 'Enregistrer le contrôle' "$tmp/response"
[[ $(sql "SELECT count(*) FROM lease_reviews WHERE lease_id=$manual_lease") == 1 ]]
[[ $(sql "SELECT to_jsonb(r) FROM lease_reviews r WHERE id=$manual_review") == "$manual_facts" ]]
post 303 /leases "$manual_edit"
get 200 "/leases/$manual_lease/review"
grep -Fq 'name="received" value="900"' "$tmp/response"
grep -Fq 'Solde déclaré restant dû' "$tmp/response"
get 200 /
grep -Fq 'Dépôt à restituer · Manual review fixture' "$tmp/response"
[[ $(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE lease_id=$manual_lease") == "$manual_due" ]]
[[ $(sql "SELECT count(*) FROM payments p JOIN rent_dues d ON d.id=p.due_id WHERE d.lease_id=$manual_lease") == 0 ]]
post_review 303 "/leases/$manual_lease/review" "revision=$manual_review&lease_keys_on=2024-01-31&leaving=yes&same=&received=&deductions=&deposit_state="
[[ $(sql "SELECT count(*) FROM lease_reviews WHERE lease_id=$manual_lease") == 2 ]]
[[ $(sql "SELECT facts->>'received' FROM lease_reviews WHERE lease_id=$manual_lease ORDER BY id DESC LIMIT 1") == '' ]]
[[ $(sql "SELECT to_jsonb(r) FROM lease_reviews r WHERE id=$manual_review") == "$manual_facts" ]]
get 200 /
grep -Fq 'Dépôt à vérifier · Manual review fixture' "$tmp/response"
assert_absent 'Dépôt à restituer · Manual review fixture' "$tmp/response"
echo 'Unsupported reviews remain read-only; active deposit evidence survives a return to ordinary review, and explicit clearing remains possible.'
echo 'Reasoned original deposit corrections preserve before/after evidence and real payment, receipt and deposit declarations.'

# Unicode identifiers are legitimate identity data, not a document-format error.
# Unsupported text must roll back issuance rather than silently alter the name.
for unicode_case in supported unsupported; do
  post 303 /properties "id=0&label=Unicode+receipt+$unicode_case&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal"
  unicode_prop=$(sql "SELECT id FROM properties WHERE label='Unicode receipt $unicode_case'")
  unicode_name='Nguyễn+Văn+An+et+Σοφία+Алексей'
  if [[ "$unicode_case" == unsupported ]]; then unicode_name='李+Fictif'; fi
  post 303 /leases "id=0&property_id=$unicode_prop&tenant_name=$unicode_name&tenant_email=&kind=empty&charge_type=provisions&due_day=5&advance_months=1&deposit=0&rent=100&charges=20&start_on=2024-06-01&end_on=2024-06-30&signed_on=2024-05-01&tracking_mode=start"
  unicode_due=$(sql "SELECT d.id FROM rent_dues d JOIN leases l ON l.id=d.lease_id WHERE l.property_id=$unicode_prop")
  post 303 "/rent/$unicode_due/identity" "ownership=personal&tenant_name=$unicode_name&tenant_address=Dvořák+Fictif&rental_address=Jose%CC%81+Fictif&owner_name=Łukasz+Żółć&owner_address=Adresse+fictive"
  post 303 /payments "due_id=$unicode_due&external_reference=UNICODE-$unicode_case-PART&amount=40&received_on=2024-06-05"
  unicode_payment=$(sql "SELECT id FROM payments WHERE due_id=$unicode_due")
  if [[ "$unicode_case" == supported ]]; then
    post 303 "/payment-receipts/$unicode_payment" ''
    get 200 "/payment-receipts/$unicode_payment"
    cp "$tmp/response" "$tmp/unicode-partial.pdf"
    pdftotext -layout "$tmp/unicode-partial.pdf" "$tmp/unicode-partial.txt"
    grep -Fq 'REÇU DE PAIEMENT PARTIEL' "$tmp/unicode-partial.txt"
    grep -Fq 'Ce versement reçu : 40,00 €' "$tmp/unicode-partial.txt"
  else
    post 400 "/payment-receipts/$unicode_payment" ''
    grep -Fq 'caractères non pris en charge' "$tmp/response"
    [[ $(sql "SELECT count(*) FROM payment_receipts WHERE payment_id=$unicode_payment") == 0 ]]
    [[ $(sql "SELECT count(*) FROM payment_receipt_deliveries WHERE payment_id=$unicode_payment") == 0 ]]
  fi
  post 303 /payments "due_id=$unicode_due&external_reference=UNICODE-$unicode_case-FINAL&amount=80&received_on=2024-06-07"
  if [[ "$unicode_case" == supported ]]; then
    post 303 "/receipts/$unicode_due" ''
    get 200 "/receipts/$unicode_due"
    cp "$tmp/response" "$tmp/unicode-full.pdf"
    pdftotext -layout "$tmp/unicode-full.pdf" "$tmp/unicode-full.txt"
    grep -Fq 'QUITTANCE DE LOYER' "$tmp/unicode-full.txt"
    grep -Fq 'Loyer hors charges : 100,00 €' "$tmp/unicode-full.txt"
    grep -Fq 'Provision pour charges : 20,00 €' "$tmp/unicode-full.txt"
    grep -Fq 'Total reçu : 120,00 €' "$tmp/unicode-full.txt"
    for document in partial full; do
      for field in 'Łukasz Żółć' 'Nguyễn Văn An et Σοφία Алексей' 'Dvořák Fictif' 'José Fictif' 'Période : du 01/06/2024 au 30/06/2024'; do
        grep -Fq "$field" "$tmp/unicode-$document.txt"
      done
      pdffonts "$tmp/unicode-$document.pdf" | awk 'NR > 2 { if ($(NF-4) != "yes" || $(NF-3) != "yes" || $(NF-2) != "yes") exit 1; n++ } END { if (n != 2) exit 1 }'
    done
    get 200 "/payment-receipts/$unicode_payment"
    cmp "$tmp/unicode-partial.pdf" "$tmp/response"
    # The canonical equivalence of printed accents is not a database rewrite.
    [[ $(sql "SELECT rental_address FROM rent_dues WHERE id=$unicode_due") == $'Jose\u0301 Fictif' ]]
  else
    post 400 "/receipts/$unicode_due" ''
    grep -Fq 'caractères non pris en charge' "$tmp/response"
    [[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$unicode_due") == 0 ]]
    [[ $(sql "SELECT count(*) FROM receipt_requests WHERE due_id=$unicode_due") == 0 ]]
    [[ $(sql "SELECT count(*) FROM payment_receipts WHERE payment_id=$unicode_payment") == 0 ]]
    [[ $(sql "SELECT paid FROM rent_ledger WHERE id=$unicode_due") == 12000 ]]
  fi
done
echo 'Unicode receipt extraction, font embedding, archived bytes and rejection without issuance passed.'
# Long, valid field lengths must not silently lose identity text at a page break.
printf -v wide_identity '%0200d' 0
wide_identity=${wide_identity//0/W}
post 303 /properties 'id=0&label=Long+receipt+fixture&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
wide_property=$(sql "SELECT id FROM properties WHERE label='Long receipt fixture'")
post 303 /leases "id=0&property_id=$wide_property&tenant_name=$wide_identity&tenant_email=&kind=empty&charge_type=provisions&due_day=5&advance_months=1&deposit=0&rent=100&charges=20&start_on=2024-06-01&end_on=2024-06-30&signed_on=2024-05-01&tracking_mode=start"
wide_due=$(sql "SELECT d.id FROM rent_dues d JOIN leases l ON l.id=d.lease_id WHERE l.property_id=$wide_property")
post 303 "/rent/$wide_due/identity" "ownership=personal&tenant_name=$wide_identity&tenant_address=$wide_identity&rental_address=$wide_identity&owner_name=$wide_identity&owner_address=$wide_identity"
post 303 /payments "due_id=$wide_due&external_reference=LONG-UNICODE-PART&amount=40&received_on=2024-06-05"
wide_payment=$(sql "SELECT id FROM payments WHERE due_id=$wide_due")
post 303 "/payment-receipts/$wide_payment" ''
get 200 "/payment-receipts/$wide_payment"
pdftotext -layout "$tmp/response" "$tmp/wide-partial.txt"
[[ $(tr -cd W < "$tmp/wide-partial.txt" | wc -c) == 1000 ]]
grep -Fq 'Signature du bailleur ou de son mandataire :' "$tmp/wide-partial.txt"
post 303 /payments "due_id=$wide_due&external_reference=LONG-UNICODE-FINAL&amount=80&received_on=2024-06-07"
post 303 "/receipts/$wide_due" ''
get 200 "/receipts/$wide_due"
pdftotext -layout "$tmp/response" "$tmp/wide-full.txt"
[[ $(tr -cd W < "$tmp/wide-full.txt" | wc -c) == 1000 ]]
grep -Fq 'Signature du bailleur ou de son mandataire :' "$tmp/wide-full.txt"

# Date-effective contractual display and review evidence are independent from
# raw latest amendment inputs and from immutable rent-due snapshots.
post 303 /properties 'id=0&label=Effective+charge+review&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal'
effective_prop=$(sql "SELECT id FROM properties WHERE label='Effective charge review'")
effective_start=$(sql "SELECT (date_trunc('month',current_date)-interval '2 months')::date")
effective_next=$(sql "SELECT (date_trunc('month',current_date)+interval '1 month')::date")
effective_today=$(sql "SELECT current_date")
effective_prior=$(sql "SELECT (date_trunc('month',current_date)-interval '1 month')::date")
effective_terms="property_id=$effective_prop&tenant_name=Fictive+effective&tenant_email=&kind=furnished&start_on=$effective_start&end_on=&tracking_mode=start&charge_type=provisions&rent=900&charges=100&due_day=5&deposit=0"
post 303 /leases "id=0&$effective_terms"
effective_lease=$(sql "SELECT id FROM leases WHERE property_id=$effective_prop")
post_review 303 "/leases/$effective_lease/review" 'revision=0&paid=100&actual=99.99&statement=2028-01-31'
get 200 "/leases/$effective_lease/review"
grep -Fq 'À rembourser : 0,01 €' "$tmp/response"
grep -Fq '31/07/2028' "$tmp/response"
revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$effective_lease")
old_context=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
version=$(sql "SELECT xmin::text FROM leases WHERE id=$effective_lease")
future_terms="${effective_terms/rent=900/rent=970}"
future_terms="${future_terms/charges=100/charges=110}"
future_terms="${future_terms/charge_type=provisions/charge_type=flat}"
future_terms="${future_terms/due_day=5/due_day=7}"
future_terms="${future_terms/&tracking_mode=start/}"
post 303 /leases "id=$effective_lease&lease_version=$version&$future_terms&terms_effective_on=$effective_next&confirm_old_terms=yes"
for section in overview leases; do
  get 200 "/properties/$effective_prop/$section"
  grep -Fq '900,00 €' "$tmp/response"
  grep -Fq '100,00 €' "$tmp/response"
  grep -Fq 'Conditions programmées au' "$tmp/response"
  grep -Fq 'loyer 970,00 €' "$tmp/response"
  grep -Fq 'charges 110,00 € (forfait)' "$tmp/response"
done
get 200 "/properties/$effective_prop/lease?edit=$effective_lease"
grep -Eq 'name="rent"[^>]*value="970,00"' "$tmp/response"
grep -Eq 'name="charges"[^>]*value="110,00"' "$tmp/response"
get 200 "/leases/$effective_lease/review"
grep -Fq 'À rembourser : 0,01 €' "$tmp/response"
assert_absent 'Forfait : aucune régularisation ultérieure' "$tmp/response"
context=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 400 "/leases/$effective_lease/review" "revision=$revision&charge_context=$old_context&paid=900"
post 303 "/leases/$effective_lease/review" "revision=$revision&charge_context=$context&water=yes"
[[ $(sql "SELECT (facts->>'paid')||'|'||(facts->>'actual')||'|'||(facts->>'statement') FROM lease_reviews WHERE lease_id=$effective_lease ORDER BY id DESC LIMIT 1") == '100|99.99|2028-01-31' ]]
due_fingerprint=$(sql "SELECT encode(sha256(convert_to(coalesce(jsonb_agg(to_jsonb(d) ORDER BY d.id),'[]'::jsonb)::text,'UTF8')),'hex') FROM rent_dues d WHERE lease_id=$effective_lease")
# Model passage across the effective boundary without rewriting the lease row
# or any due, by moving only the synthetic history boundary into the past.
sql "UPDATE lease_term_history SET valid_until='$effective_prior' WHERE lease_id=$effective_lease" >/dev/null
get 200 "/properties/$effective_prop/leases"
grep -Fq '970,00 €' "$tmp/response"
grep -Fq '110,00 €' "$tmp/response"
assert_absent 'Conditions programmées au' "$tmp/response"
get 200 "/leases/$effective_lease/review"
grep -Fq 'Forfait : aucune régularisation ultérieure pour les périodes au forfait' "$tmp/response"
grep -Fq 'Aucun solde ni délai calculé sans exercice identifié' "$tmp/response"
assert_absent 'À rembourser : 0,01 €' "$tmp/response"
grep -Fq 'name="paid" value="100"' "$tmp/response"
revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$effective_lease")
post 400 "/leases/$effective_lease/review" "revision=$revision&charge_context=$context&paid=900"
new_context=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
post 303 "/leases/$effective_lease/review" "revision=$revision&charge_context=$new_context&water=no"
[[ $(sql "SELECT (facts->>'paid')||'|'||(facts->>'actual')||'|'||(facts->>'statement') FROM lease_reviews WHERE lease_id=$effective_lease ORDER BY id DESC LIMIT 1") == '100|99.99|2028-01-31' ]]
revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$effective_lease")
post 303 "/leases/$effective_lease/review" "revision=$revision&charge_context=$new_context&paid=&actual=125&statement="
[[ $(sql "SELECT (facts->>'paid')||'|'||(facts->>'actual')||'|'||(facts->>'statement') FROM lease_reviews WHERE lease_id=$effective_lease ORDER BY id DESC LIMIT 1") == '|125|' ]]
# The reverse transition is equally ambiguous, not a basis for a balance.
sql "UPDATE lease_term_history SET charge_type='flat' WHERE lease_id=$effective_lease; UPDATE leases SET charge_type='provisions' WHERE id=$effective_lease" >/dev/null
get 200 "/leases/$effective_lease/review"
grep -Fq 'Aucun solde ni délai calculé sans exercice identifié' "$tmp/response"
assert_absent 'Régularisation annuelle à préparer' "$tmp/response"
# An exit before the recorded future amendment shows the historical terms.
sql "UPDATE lease_term_history SET valid_until='$effective_next',charge_type='provisions' WHERE lease_id=$effective_lease; UPDATE leases SET end_on='$effective_today'::date-1,charge_type='flat' WHERE id=$effective_lease" >/dev/null
get 200 "/properties/$effective_prop/leases"
grep -Fq 'Conditions applicables au dernier jour dû' "$tmp/response"
grep -Fq '900,00 €' "$tmp/response"
grep -Fq 'hors période du bail' "$tmp/response"
assert_absent 'loyer 970,00 €' "$tmp/response"
get 200 "/leases/$effective_lease/review"
assert_absent 'Forfait : aucune régularisation ultérieure' "$tmp/response"
[[ $(sql "SELECT encode(sha256(convert_to(coalesce(jsonb_agg(to_jsonb(d) ORDER BY d.id),'[]'::jsonb)::text,'UTF8')),'hex') FROM rent_dues d WHERE lease_id=$effective_lease") == "$due_fingerprint" ]]
# A future lease with a later scheduled amendment shows conditions at entry.
post 303 /properties 'id=0&label=Future+effective+fixture&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal'
future_prop=$(sql "SELECT id FROM properties WHERE label='Future effective fixture'")
future_later=$(sql "SELECT ('$effective_next'::date+interval '1 month')::date")
post 303 /leases "id=0&property_id=$future_prop&tenant_name=Fictitious+future&tenant_email=&kind=furnished&start_on=$effective_next&end_on=&charge_type=provisions&rent=900&charges=100&due_day=5&deposit=0"
future_lease=$(sql "SELECT id FROM leases WHERE property_id=$future_prop")
post 303 /leases "id=$future_lease&property_id=$future_prop&tenant_name=Fictitious+future&tenant_email=&kind=furnished&start_on=$effective_next&end_on=&charge_type=flat&rent=970&charges=110&due_day=7&deposit=0&terms_effective_on=$future_later"
get 200 "/properties/$future_prop/leases"
grep -Fq "Conditions prévues à l’entrée" "$tmp/response"
grep -Fq '900,00 €' "$tmp/response"
grep -Fq 'loyer 970,00 €' "$tmp/response"
get 200 "/leases/$future_lease/review"
grep -Fq 'Mode de charges prévu au' "$tmp/response"
assert_absent 'Forfait : aucune régularisation ultérieure' "$tmp/response"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$future_lease") == 0 ]]
echo 'Date-effective lease display and historical charge review evidence passed.'

# A migrated schema-2 due retains NULL mode even when the mutable lease now
# says provisions (see the actual migration fixture in upgrade.sql). Preserve
# the review inputs but never calculate a definite balance/deadline from them.
post 303 /properties 'id=0&label=Legacy+unknown+charge+review&address=Test&kind=Studio&rooms=1&surface=30&ownership=personal'
legacy_charge_prop=$(sql "SELECT id FROM properties WHERE label='Legacy unknown charge review'")
post 303 /leases "id=0&property_id=$legacy_charge_prop&tenant_name=Fictitious+legacy+charge&tenant_email=&kind=furnished&start_on=2024-01-01&end_on=2024-01-31&tracking_mode=start&charge_type=provisions&rent=100&charges=20&due_day=5&deposit=0"
legacy_charge_lease=$(sql "SELECT id FROM leases WHERE property_id=$legacy_charge_prop")
legacy_charge_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$legacy_charge_lease")
sql "UPDATE rent_dues SET charge_type=NULL WHERE id=$legacy_charge_due" >/dev/null
[[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$legacy_charge_lease") == 0 ]]
post_review 303 "/leases/$legacy_charge_lease/review" 'revision=0&paid=100&actual=99.99&statement=2024-02-01'
get 200 "/leases/$legacy_charge_lease/review"
grep -Fq 'Au moins une échéance conserve un mode de charges non renseigné' "$tmp/response"
grep -Fq 'Aucun solde ni délai calculé sans exercice identifié' "$tmp/response"
assert_absent 'À rembourser : 0,01 €' "$tmp/response"
assert_absent 'Régularisation au plus tôt' "$tmp/response"
[[ $(sql "SELECT (facts->>'paid')||'|'||(facts->>'actual')||'|'||(facts->>'statement') FROM lease_reviews WHERE lease_id=$legacy_charge_lease") == '100|99.99|2024-02-01' ]]
legacy_review=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$legacy_charge_lease")
legacy_context=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
legacy_amend="kind=terms&rent=100&charges=20&due_on=2024-01-05&charge_type=flat&reason=Fictional+confirmed+original+mode&version=$(due_version "$legacy_charge_due")"
# Prove both requests wait on the same lease lock, in controlled order, not
# merely sequential requests. A terms correction that commits first must
# invalidate the old context even when ambiguity remains true (NULL -> flat).
ordered_review_race() {
  local first_route="$1" first_data="$2" second_route="$3" second_data="$4" first_pid second_pid
  start_lock "SELECT id FROM leases WHERE id=$legacy_charge_lease FOR UPDATE"
  request -sS -o "$tmp/race-first-body" -w '%{http_code}' -H "Origin: $base" -d "$first_data" "$base$first_route" >"$tmp/race-first-status" &
  first_pid=$!
  wait_for_sql 1 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT%FROM leases%FOR UPDATE%'"
  request -sS -o "$tmp/race-second-body" -w '%{http_code}' -H "Origin: $base" -d "$second_data" "$base$second_route" >"$tmp/race-second-status" &
  second_pid=$!
  wait_for_sql 2 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND query LIKE 'SELECT%FROM leases%FOR UPDATE%'"
  release_lock
  wait "$first_pid"
  wait "$second_pid"
  race_first=$(cat "$tmp/race-first-status")
  race_second=$(cat "$tmp/race-second-status")
}
ordered_review_race "/rent/$legacy_charge_due/amendment" "$legacy_amend" "/leases/$legacy_charge_lease/review" "revision=$legacy_review&charge_context=$legacy_context&paid=900"
[[ "$race_first,$race_second" == '303,400' ]]
[[ $(sql "SELECT count(*) FROM lease_reviews WHERE lease_id=$legacy_charge_lease") == 1 ]]
[[ $(sql "SELECT charge_type FROM rent_dues WHERE id=$legacy_charge_due") == flat ]]
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$legacy_charge_due AND kind='terms' AND before_state->>'charge_type' IS NULL AND after_state->>'charge_type'='flat'") == 1 ]]
get 200 "/leases/$legacy_charge_lease/review"
grep -Fq 'Aucun solde ni délai calculé sans exercice identifié' "$tmp/response"
legacy_context=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
# Review first is allowed to commit its observation, then the subsequent
# correction safely changes what a fresh review can calculate.
legacy_amend="kind=terms&rent=100&charges=20&due_on=2024-01-05&charge_type=provisions&reason=Fictional+corrected+evidence&version=$(due_version "$legacy_charge_due")"
ordered_review_race "/leases/$legacy_charge_lease/review" "revision=$legacy_review&charge_context=$legacy_context&water=yes" "/rent/$legacy_charge_due/amendment" "$legacy_amend"
[[ "$race_first,$race_second" == '303,303' ]]
[[ $(sql "SELECT count(*) FROM lease_reviews WHERE lease_id=$legacy_charge_lease") == 2 ]]
[[ $(sql "SELECT (facts->>'paid')||'|'||(facts->>'actual')||'|'||(facts->>'statement') FROM lease_reviews WHERE lease_id=$legacy_charge_lease ORDER BY id DESC LIMIT 1") == '100|99.99|2024-02-01' ]]
get 200 "/leases/$legacy_charge_lease/review"
grep -Fq 'À rembourser : 0,01 €' "$tmp/response"
legacy_revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$legacy_charge_lease")
legacy_observed=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
# ABA of the mode must not revive the form, even though its final mode and
# ambiguity agree with the original observation.
for mode in flat provisions; do
  post 303 "/rent/$legacy_charge_due/amendment" "kind=terms&rent=100&charges=20&due_on=2024-01-05&charge_type=$mode&reason=Fictional+mode+correction&version=$(due_version "$legacy_charge_due")"
done
post 400 "/leases/$legacy_charge_lease/review" "revision=$legacy_revision&charge_context=$legacy_observed&paid=900"
[[ $(sql "SELECT count(*) FROM lease_reviews WHERE lease_id=$legacy_charge_lease") == 2 ]]
[[ $(sql "SELECT count(*) FROM due_snapshot_changes WHERE due_id=$legacy_charge_due AND kind='terms'") == 4 ]]
# A future lease may hold explicit declarations, but they cannot establish
# an actual annual balance before the tenancy begins.
post_review 303 "/leases/$future_lease/review" 'revision=0&paid=100&actual=99.99&statement=2028-02-01'
get 200 "/leases/$future_lease/review"
grep -Fq "Le bail n’a pas débuté. Aucun solde ni délai calculé avant l’entrée" "$tmp/response"
assert_absent 'À rembourser : 0,01 €' "$tmp/response"
assert_absent 'Régularisation au plus tôt' "$tmp/response"
echo 'Legacy unknown modes, future declarations, lease-serialized charge review races and ABA passed.'

# A successful or rejected due-detail mutation keeps the original filtered list
# context; only navigation changes, never the existing payment/document guards.
post 303 /properties 'id=0&label=Rent+return+fixture&address=Fictional+flat&kind=Studio&rooms=1&surface=30&ownership=personal'
return_prop=$(sql "SELECT id FROM properties WHERE label='Rent return fixture'")
post 303 /leases "id=0&property_id=$return_prop&tenant_name=Fictional+navigation&tenant_email=&kind=empty&charge_type=provisions&due_day=5&advance_months=1&deposit=0&rent=100&charges=20&start_on=2024-01-01&end_on=2024-12-31&signed_on=2023-12-01&tracking_mode=start"
return_due=$(sql "SELECT d.id FROM rent_dues d JOIN leases l ON l.id=d.lease_id WHERE l.property_id=$return_prop ORDER BY period_start LIMIT 1")
return_context="from=rent&month=&filter=late&property=$return_prop&page=2"
return_html="from=rent&#38;month=&#38;filter=late&#38;property=$return_prop&#38;page=2"
return_list="/rent?month=&#38;filter=late&#38;property=$return_prop&#38;page=2"
return_version=$(due_version "$return_due")
get 200 "/rent/$return_due?$return_context"
grep -Fq "action=\"/payments?$return_html\"" "$tmp/response"
grep -Fq "href=\"$return_list\"" "$tmp/response"
post 400 "/payments?$return_context" "due_id=$return_due&due_version=$return_version&amount=invalid&received_on=2024-01-05&external_reference=RETURN-VALID"
grep -Fq "href=\"$return_list\"" "$tmp/response"
grep -Fq "action=\"/payments?$return_html\"" "$tmp/response"
grep -Fq "href=\"/rent/$return_due?$return_html\"" "$tmp/response"
grep -Fq 'value="invalid"' "$tmp/response"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$return_due") == 0 ]]
return_status=$(request -sS -D "$tmp/return-headers" -o /dev/null -w '%{http_code}' -H "Origin: $base" -d "due_id=$return_due&due_version=$return_version&amount=120&received_on=2024-01-05&external_reference=RETURN-VALID" "$base/payments?$return_context")
[[ "$return_status" == 303 ]]
grep -ixF "location: /rent/$return_due?$return_context" <(tr -d '\r' < "$tmp/return-headers")
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$return_due") == 12000 ]]
# A malicious/invalid navigation hint cannot change the payment target or URL.
post 400 "/payments?$return_context" "due_id=$return_due&due_version=$return_version&amount=1&received_on=2024-01-05&external_reference=RETURN-STALE"
grep -Fq "href=\"$return_list\"" "$tmp/response"
[[ $(sql "SELECT count(*) FROM payments WHERE due_id=$return_due") == 1 ]]
if [[ $(sql "SELECT identity_confirmed FROM rent_dues WHERE id=$return_due") == f ]]; then
  post 303 "/rent/$return_due/identity?$return_context" 'ownership=personal&tenant_name=Fictional+navigation&tenant_address=Fictional+flat&rental_address=Fictional+flat&owner_name=Fictional+owner&owner_address=Fictional+address'
fi
return_version=$(due_version "$return_due")
return_status=$(request -sS -D "$tmp/return-headers" -o /dev/null -w '%{http_code}' -H "Origin: $base" -d '' "$base/receipts/$return_due?version=$return_version&$return_context")
[[ "$return_status" == 303 ]]
grep -ixF "location: /rent/$return_due?$return_context#receipt-action" <(tr -d '\r' < "$tmp/return-headers")
get 200 "/rent/$return_due?$return_context"
grep -Fq "href=\"$return_list\"" "$tmp/response"
get 200 "/rent/$return_due?from=rent&month=2024-99&property=evil&page=evil"
grep -Fq 'href="/rent?month=2024-01&#38;filter=all&#38;property=0&#38;page=1"' "$tmp/response"
get 200 "/rent/$return_due?from=https%3A%2F%2Foutside.invalid&month=&property=1&page=2"
grep -Fq 'href="/rent?month=2024-01&#38;filter=all&#38;property=0&#38;page=1"' "$tmp/response"
# Invalid optional navigation must not affect a real financial write. Exercise
# Chrono's permissive whitespace parsing boundary with four separate dues.
for encoded in %0A %0D %09 %20; do
  malformed_due=$(sql "SELECT d.id FROM rent_dues d JOIN leases l ON l.id=d.lease_id WHERE l.property_id=$return_prop AND NOT EXISTS (SELECT 1 FROM payments p WHERE p.due_id=d.id) ORDER BY period_start LIMIT 1")
  malformed_version=$(due_version "$malformed_due")
  malformed_context="from=rent&month=2026-${encoded}1&filter=late&property=$return_prop&page=2"
  malformed_data="due_id=$malformed_due&due_version=$malformed_version&amount=120&received_on=2024-12-31&external_reference=RETURN-MALFORMED-$malformed_due"
  return_status=$(request -sS -D "$tmp/return-headers" -o /dev/null -w '%{http_code}' -H "Origin: $base" -d "$malformed_data" "$base/payments?$malformed_context")
  [[ "$return_status" == 303 ]]
  grep -ixF "location: /rent/$malformed_due" <(tr -d '\r' < "$tmp/return-headers")
  [[ $(sql "SELECT paid FROM rent_ledger WHERE id=$malformed_due") == 12000 ]]
  post 409 "/payments?$malformed_context" "$malformed_data"
  post 400 "/payments?$malformed_context" "${malformed_data/RETURN-MALFORMED/RETURN-MALFORMED-STALE}"
  [[ $(sql "SELECT count(*) FROM payments WHERE due_id=$malformed_due") == 1 ]]
done
echo 'Due-detail PRG, error recovery, stale guard and invalid navigation fallback passed.'

# An earlier correction to an unstarted lease with a fixed cutoff equal to
# its original start must not silently omit the newly added rent period.
tracking_today=$(sql 'SELECT current_date')
tracking_next=$(sql "SELECT (date_trunc('month',current_date)+interval '1 month')::date")
tracking_later=$(sql "SELECT (date_trunc('month',current_date)+interval '2 months')::date")
tracking_month_end=$(sql "SELECT (date_trunc('month',current_date)+interval '1 month - 1 day')::date")
tracking_past=$(sql 'SELECT current_date-1')
tracking_fixture() {
  local label="$1" initial="$2" mode="$3" signature="${4:-}" prop
  post 303 /properties "id=0&label=$label&address=Fictional+address&kind=Studio&rooms=1&surface=30&ownership=personal"
  prop=$(sql "SELECT id FROM properties WHERE label=replace('$label','+',' ')")
  tracking_terms="property_id=$prop&tenant_name=Fictional+tracking+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=31&advance_months=1&deposit=900&rent=900&charges=60&end_on=&signed_on=$signature"
  post 303 /leases "id=0&$tracking_terms&start_on=$initial$mode"
  tracking_lease=$(sql "SELECT id FROM leases WHERE property_id=$prop")
  tracking_edit="id=$tracking_lease&$tracking_terms"
  [[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$tracking_lease") == 0 ]]
  [[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$tracking_lease") == 0 ]]
}
tracking_fixture Tracking+default+fixture "$tracking_next" '' "$tracking_today"
tracking_version=$(sql "SELECT xmin::text FROM leases WHERE id=$tracking_lease")
tracking_original=$(sql "SELECT to_jsonb(l) FROM leases l WHERE id=$tracking_lease")
tracking_original_basis=$(sql "SELECT rent_cents||'|'||charges_cents||'|'||deposit_cents||'|'||deposit_basis_rent_cents||'|'||deposit_basis_kind||'|'||deposit_basis_advance_months||'|'||signed_on FROM leases WHERE id=$tracking_lease")
post 400 /leases "$tracking_edit&start_on=$tracking_today"
grep -Fq 'Le nouveau début du bail précède le début du suivi financier.' "$tmp/response"
grep -Fq "name=\"start_on\" value=\"$tracking_today\"" "$tmp/response"
grep -Fq 'name="tracking_date_choice"' "$tmp/response"
post 400 /leases "$tracking_edit&start_on=$tracking_today&tracking_date_choice=unrecognized"
post 400 /leases "$tracking_edit&start_on=$tracking_today&tracking_date_choice=align&tracking_mode=start"
post 400 /leases "$tracking_edit&start_on=$tracking_past&tracking_date_choice=align"
post 400 /leases "$tracking_edit&start_on=$tracking_next&tracking_date_choice=keep"
[[ $(sql "SELECT to_jsonb(l) FROM leases l WHERE id=$tracking_lease") == "$tracking_original" ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$tracking_lease") == 0 ]]
post 303 /leases "$tracking_edit&start_on=$tracking_today&tracking_date_choice=align&lease_version=$tracking_version"
[[ $(sql "SELECT start_on||'|'||tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_today|$tracking_today" ]]
[[ $(sql "SELECT rent_cents||'|'||charges_cents||'|'||deposit_cents||'|'||deposit_basis_rent_cents||'|'||deposit_basis_kind||'|'||deposit_basis_advance_months||'|'||signed_on FROM leases WHERE id=$tracking_lease") == "$tracking_original_basis" ]]
[[ $(sql "SELECT count(*) FROM lease_term_history WHERE lease_id=$tracking_lease") == 0 ]]
if [[ "$tracking_today" == *-01 ]]; then
  [[ $(sql "SELECT period_start||'|'||period_end||'|'||due_on||'|'||rent_cents||'|'||charges_cents FROM rent_dues WHERE lease_id=$tracking_lease") == "$tracking_today|$tracking_month_end|$tracking_month_end|90000|6000" ]]
else
  # Incomplete months still need explicit amounts, not a guessed proration.
  [[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$tracking_lease") == 0 ]]
  [[ $(sql "SELECT period_start||'|'||period_end||'|'||partial FROM pending_periods WHERE lease_id=$tracking_lease") == "$tracking_today|$tracking_month_end|true" ]]
fi
post 400 /leases "$tracking_edit&start_on=$tracking_today&tracking_date_choice=keep&lease_version=$tracking_version"
[[ $(sql "SELECT tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_today" ]]

# Explicitly chosen cutoff equal to the old start is indistinguishable from
# the default stored value; retaining it is a separate explicit choice.
tracking_fixture Tracking+explicit+fixture "$tracking_next" "&tracking_mode=date&tracking_start_on=$tracking_next"
post 400 /leases "$tracking_edit&start_on=$tracking_today"
post 303 /leases "$tracking_edit&start_on=$tracking_today&tracking_date_choice=keep"
[[ $(sql "SELECT start_on||'|'||tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_today|$tracking_next" ]]
get 200 "/properties/$(sql "SELECT property_id FROM leases WHERE id=$tracking_lease")/rent"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$tracking_lease") == 0 ]]
[[ $(sql "SELECT count(*) FROM pending_periods WHERE lease_id=$tracking_lease") == 0 ]]

# Keep the existing behavior for explicit fixed cutoffs not equal to the old
# start, and for follow-start (NULL) tracking.
tracking_fixture Tracking+different+cutoff "$tracking_next" "&tracking_mode=date&tracking_start_on=$tracking_later"
post 400 /leases "$tracking_edit&start_on=$tracking_today&tracking_date_choice=align"
post 303 /leases "$tracking_edit&start_on=$tracking_today"
[[ $(sql "SELECT tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_later" ]]
tracking_fixture Tracking+follow+start "$tracking_next" '&tracking_mode=start'
post 400 /leases "$tracking_edit&start_on=$tracking_today&tracking_date_choice=keep"
post 303 /leases "$tracking_edit&start_on=$tracking_today"
[[ $(sql "SELECT tracking_start_on IS NULL FROM leases WHERE id=$tracking_lease") == t ]]

# A future-to-future correction does not create today's dues. Evaluate the
# exact scheduler view as a read-only projection on a future leap day/month.
tracking_leap=$(sql "SELECT make_date(y,2,1) FROM generate_series(extract(year FROM current_date)::int+1,extract(year FROM current_date)::int+8) y WHERE extract(day FROM make_date(y,3,1)-1)=29 ORDER BY y LIMIT 1")
tracking_leap_end=$(sql "SELECT ('$tracking_leap'::date+interval '1 month - 1 day')::date")
tracking_leap_old=$(sql "SELECT ('$tracking_leap'::date+interval '1 month')::date")
tracking_fixture Tracking+future+leap "$tracking_leap_old" ''
post 303 /leases "$tracking_edit&start_on=$tracking_leap&tracking_date_choice=align"
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$tracking_lease") == 0 ]]
tracking_view=$(sql "SELECT regexp_replace(pg_get_viewdef('pending_periods'::regclass,true),'CURRENT_DATE','DATE ''$tracking_leap''','gi')")
tracking_view=${tracking_view%;}
[[ $(sql "SELECT period_start||'|'||period_end||'|'||due_on||'|'||partial FROM ($tracking_view) m WHERE lease_id=$tracking_lease") == "$tracking_leap|$tracking_leap_end|$tracking_leap_end|false" ]]

# Two simultaneous, conflicting choices based on one observed lease version
# cannot both save. No generated period yet; the winner determines the cutoff.
tracking_fixture Tracking+race+fixture "$tracking_later" ''
tracking_version=$(sql "SELECT xmin::text FROM leases WHERE id=$tracking_lease")
race "SELECT id FROM leases WHERE id=$tracking_lease FOR UPDATE" /leases "$tracking_edit&start_on=$tracking_next&lease_version=$tracking_version&tracking_date_choice=align" /leases "$tracking_edit&start_on=$tracking_next&lease_version=$tracking_version&tracking_date_choice=keep"
expect_race_pair '303,400'
if [[ "$race_first" == 303 ]]; then
  [[ $(sql "SELECT tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_next" ]]
else
  [[ $(sql "SELECT tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_later" ]]
fi
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$tracking_lease") == 0 ]]

# A nonfinancial review alone is not financial evidence. A subsequent actual
# deposit receipt review commits while the real correction POST is queued:
# the second fresh read under the lease lock must reject the obsolete choice.
tracking_fixture Tracking+evidence+fixture "$tracking_later" '' "$tracking_today"
post_review 303 "/leases/$tracking_lease/review" 'revision=0&gas=no'
tracking_revision=$(sql "SELECT max(id) FROM lease_reviews WHERE lease_id=$tracking_lease")
get 200 "/properties/$(sql "SELECT property_id FROM leases WHERE id=$tracking_lease")/lease?edit=$tracking_lease"
grep -Fq 'name="tracking_date_choice"' "$tmp/response"
get 200 "/leases/$tracking_lease/review"
tracking_context=$(sed -n 's/.*name="charge_context" value="\([^"]*\)".*/\1/p' "$tmp/response")
tracking_version=$(sql "SELECT xmin::text FROM leases WHERE id=$tracking_lease")
start_lock "SELECT id FROM leases WHERE id=$tracking_lease FOR UPDATE"
request -sS -o "$tmp/tracking-review-body" -w '%{http_code}' -H "Origin: $base" -d "revision=$tracking_revision&charge_context=$tracking_context&received=900" "$base/leases/$tracking_lease/review" >"$tmp/tracking-review-status" &
tracking_review_pid=$!
wait_for_sql 1 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock'"
request -sS -o "$tmp/tracking-edit-body" -w '%{http_code}' -H "Origin: $base" -d "$tracking_edit&start_on=$tracking_next&lease_version=$tracking_version&tracking_date_choice=align" "$base/leases" >"$tmp/tracking-edit-status" &
tracking_edit_pid=$!
wait_for_sql 2 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock'"
release_lock
wait "$tracking_review_pid"
wait "$tracking_edit_pid"
[[ $(cat "$tmp/tracking-review-status") == 303 ]]
[[ $(cat "$tmp/tracking-edit-status") == 400 ]]
grep -Fq "Ce choix de suivi financier n’est plus disponible" "$tmp/tracking-edit-body"
[[ $(sql "SELECT start_on||'|'||tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_later|$tracking_later" ]]
[[ $(sql "SELECT facts->>'received' FROM lease_reviews WHERE lease_id=$tracking_lease ORDER BY id DESC LIMIT 1") == 900 ]]
[[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$tracking_lease") == 0 ]]
post 400 /leases "$tracking_edit&start_on=$tracking_next&tracking_date_choice=align"
# Retired financial snapshots also block the exception. Synthetic migrated
# evidence may exist even though a future lease has no active due today.
tracking_fixture Tracking+retired+fixture "$tracking_later" ''
sql "INSERT INTO rent_dues(lease_id,period_start,period_end,due_on,rent_cents,charges_cents,charge_type,cancelled_at) VALUES($tracking_lease,'$tracking_later',('$tracking_later'::date+interval '1 month - 1 day')::date,'$tracking_later',90000,6000,'provisions',now())"
tracking_retired=$(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE lease_id=$tracking_lease")
post 400 /leases "$tracking_edit&start_on=$tracking_next&tracking_date_choice=align"
[[ $(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE lease_id=$tracking_lease") == "$tracking_retired" ]]
[[ $(sql "SELECT start_on||'|'||tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_later|$tracking_later" ]]
# Outside the exception, the existing ordinary date correction keeps the
# fixed cutoff immutable, rather than rewriting the migrated financial facts.
post 303 /leases "$tracking_edit&start_on=$tracking_next"
[[ $(sql "SELECT start_on||'|'||tracking_start_on FROM leases WHERE id=$tracking_lease") == "$tracking_next|$tracking_later" ]]
[[ $(sql "SELECT to_jsonb(d) FROM rent_dues d WHERE lease_id=$tracking_lease") == "$tracking_retired" ]]
echo 'Explicit future tracking date alignment, retained cutoff, leap-month projection and stale/concurrent evidence guards passed.'

# A current net allocation is not the amount received on its original bank
# date after an outgoing refund. New partial documents in that chronological
# prefix must remain actionable, but never attest invented historical totals.
refund_fixture() {
  local label="$1" prop lease
  post 303 /properties "id=0&label=$label&address=Fictional+address&kind=Studio&rooms=1&surface=30&ownership=personal"
  prop=$(sql "SELECT id FROM properties WHERE label=replace('$label','+',' ')")
  post 303 /leases "id=0&property_id=$prop&tenant_name=Fictional+refund+tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=5&rent=900&charges=100&deposit=900&start_on=2024-01-01&end_on=2024-01-31&tracking_mode=start"
  lease=$(sql "SELECT id FROM leases WHERE property_id=$prop")
  refund_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$lease")
  post 303 "/rent/$refund_due/identity" 'ownership=personal&tenant_name=Fictional+refund+tenant&tenant_address=Fictional+address&rental_address=Fictional+address&owner_name=Fictional+landlord&owner_address=Fictional+address'
}
refund_credit() {
  local reference="$1" amount="$2" day="$3"
  post 303 /payments "due_id=$refund_due&external_reference=$reference&amount=$amount&received_on=$day"
  refund_credit_id=$(sql "SELECT id FROM payments WHERE external_reference='$reference'")
}
refund_fixture Refund+prefix+fixture
refund_credit REFUND-PREFIX-A 600 2024-01-02
refund_candidate=$refund_credit_id
refund_credit REFUND-PREFIX-B 600 2024-01-03
refund_stale_version=$(due_version "$refund_due")
# Queue a real refund first, followed by a receipt form observing the old
# state. The same due lock must serialize both operations.
start_lock "SELECT id FROM rent_dues WHERE id=$refund_due FOR UPDATE"
request -sS -o "$tmp/refund-prefix-refund" -w '%{http_code}' -H "Origin: $base" -d "due_id=$refund_due&revision=0&kind=refund&amount=200&refund_on=2024-01-04&reason=Fictional+actual+refund" "$base/payments/$refund_candidate/corrections" >"$tmp/refund-prefix-refund-status" &
refund_pid=$!
wait_for_sql 1 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock'"
request -sS -o "$tmp/refund-prefix-stale" -w '%{http_code}' -H "Origin: $base" -d '' "$base/payment-receipts/$refund_candidate?version=$refund_stale_version" >"$tmp/refund-prefix-stale-status" &
refund_issue_pid=$!
wait_for_sql 2 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock'"
release_lock
wait "$refund_pid"
wait "$refund_issue_pid"
[[ $(cat "$tmp/refund-prefix-refund-status") == 303 ]]
[[ $(cat "$tmp/refund-prefix-stale-status") == 400 ]]
grep -Fq "Les données de l’échéance ont changé" "$tmp/refund-prefix-stale"
[[ $(sql "SELECT paid FROM rent_ledger WHERE id=$refund_due") == 100000 ]]
[[ $(sql "SELECT amount_cents FROM allocated_payments WHERE id=$refund_candidate") == 40000 ]]
[[ $(sql "SELECT amount_cents FROM payments WHERE id=$refund_candidate") == 60000 ]]
refund_before=$(sql "SELECT to_jsonb(c) FROM payment_changes c WHERE payment_id=$refund_candidate ORDER BY id")
refund_version=$(due_version "$refund_due")
post 400 "/payment-receipts/$refund_candidate?version=$refund_version" ''
grep -Fq 'Un remboursement est enregistré sur ce versement ou un versement antérieur' "$tmp/response"
grep -Fq 'Reçu à établir manuellement' "$tmp/response"
assert_absent "action=\"/payment-receipts/$refund_candidate?version=" "$tmp/response"
# An unversioned direct POST cannot bypass the actual refund guard.
post 400 "/payment-receipts/$refund_candidate" ''
[[ $(sql "SELECT to_jsonb(c) FROM payment_changes c WHERE payment_id=$refund_candidate ORDER BY id") == "$refund_before" ]]
[[ $(sql "SELECT count(*) FROM payment_receipts WHERE payment_id=$refund_candidate") == 0 ]]
[[ $(sql "SELECT count(*) FROM payment_receipt_deliveries WHERE payment_id=$refund_candidate") == 0 ]]
get 404 "/payment-receipts/$refund_candidate"
get 200 "/rent/$refund_due"
grep -Fq 'Reçu à établir manuellement' "$tmp/response"
grep -Fq 'Le décompte affiche les affectations actuelles' "$tmp/response"
assert_absent "action=\"/payment-receipts/$refund_candidate?version=" "$tmp/response"
get 200 '/?month=2026-12'
grep -Fq 'Reçu à établir manuellement · Refund prefix fixture' "$tmp/response"
grep -Fq "href=\"/rent/$refund_due#payment-$refund_candidate\"" "$tmp/response"
assert_absent 'Reçu à générer · Refund prefix fixture' "$tmp/response"
# Exact final rent receipt remains available after actual reconciliation.
post 303 "/receipts/$refund_due?version=$refund_version" ''
get 200 "/receipts/$refund_due"
cp "$tmp/response" "$tmp/refund-prefix-final.pdf"
post 303 "/receipts/$refund_due" ''
get 200 "/receipts/$refund_due"
cmp "$tmp/refund-prefix-final.pdf" "$tmp/response"
get 200 '/?month=2026-12'
assert_absent 'Reçu à établir manuellement · Refund prefix fixture' "$tmp/response"

# A refund on a later credit of the same date must not block an earlier
# chronological candidate; payment ID breaks ties in receipt history.
refund_fixture Refund+later+fixture
refund_credit REFUND-LATER-A 400 2024-01-02
refund_earlier=$refund_credit_id
refund_credit REFUND-LATER-B 800 2024-01-02
refund_later=$refund_credit_id
post 303 "/payments/$refund_later/corrections" "due_id=$refund_due&revision=0&kind=refund&amount=200&refund_on=2024-01-04&reason=Fictional+later+refund"
post 303 "/payment-receipts/$refund_earlier?version=$(due_version "$refund_due")" ''
get 200 "/payment-receipts/$refund_earlier"
cp "$tmp/response" "$tmp/refund-earlier.pdf"
post_partial_delivery 303 "$refund_earlier" "consent=no&delivered_on=$(sql 'SELECT current_date')&channel=paper&signed=yes"
post 303 "/receipts/$refund_due?version=$(due_version "$refund_due")" ''
post 303 "/payment-receipts/$refund_earlier" ''
get 200 "/payment-receipts/$refund_earlier"
cmp "$tmp/refund-earlier.pdf" "$tmp/response"

# Fully refunded zero allocations disappear from the positive allocation
# projection, but their append-only refund still precedes this candidate.
refund_fixture Refund+zero+fixture
refund_credit REFUND-ZERO-A 200 2024-01-02
refund_zero=$refund_credit_id
refund_credit REFUND-ZERO-B 300 2024-01-03
refund_after_zero=$refund_credit_id
refund_credit REFUND-ZERO-C 1000 2024-01-04
post 303 "/payments/$refund_zero/corrections" "due_id=$refund_due&revision=0&kind=refund&amount=200&refund_on=2024-01-05&reason=Fictional+full+refund"
[[ $(sql "SELECT count(*) FROM allocated_payments WHERE id=$refund_zero") == 0 ]]
[[ $(sql "SELECT amount_cents FROM payment_changes WHERE payment_id=$refund_zero AND kind='refund'") == 0 ]]
post 400 "/payment-receipts/$refund_after_zero?version=$(due_version "$refund_due")" ''
grep -Fq 'Reçu à établir manuellement' "$tmp/response"
assert_absent "action=\"/payment-receipts/$refund_after_zero?version=" "$tmp/response"
[[ $(sql "SELECT count(*) FROM payment_receipts WHERE payment_id=$refund_after_zero") == 0 ]]

# A faithful legacy undated refund may precede an already archived PDF.
# Retain the old bytes/retry/handover, while refusing new false documents.
refund_fixture Refund+legacy+fixture
refund_credit REFUND-LEGACY-A 300 2024-01-02
refund_archived=$refund_credit_id
post 303 "/payment-receipts/$refund_archived?version=$(due_version "$refund_due")" ''
get 200 "/payment-receipts/$refund_archived"
cp "$tmp/response" "$tmp/refund-legacy-archive.pdf"
refund_credit REFUND-LEGACY-B 200 2024-01-03
refund_legacy_candidate=$refund_credit_id
refund_credit REFUND-LEGACY-C 700 2024-01-04
sql "INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason) VALUES($refund_archived,$refund_due,$refund_due,10000,'2024-01-02','refund','Fictional legacy undated refund')"
[[ $(sql "SELECT refund_on IS NULL AND refund_cents IS NULL FROM payment_changes WHERE payment_id=$refund_archived AND kind='refund'") == t ]]
post 400 "/payment-receipts/$refund_legacy_candidate?version=$(due_version "$refund_due")" ''
grep -Fq 'Reçu à établir manuellement' "$tmp/response"
post 303 "/payment-receipts/$refund_archived" ''
get 200 "/payment-receipts/$refund_archived"
cmp "$tmp/refund-legacy-archive.pdf" "$tmp/response"
post_partial_delivery 303 "$refund_archived" "consent=no&delivered_on=$(sql 'SELECT current_date')&channel=paper&signed=yes"
[[ $(sql "SELECT count(*) FROM payment_receipts WHERE payment_id=$refund_legacy_candidate") == 0 ]]

# Before dated refunds, the application allowed an undated refund followed
# by an ordinary correction or transfer (schema 7). Populate that legacy-
# valid append-only history; today's correction endpoints forbid these edits.
refund_fixture Refund+legacy+source
refund_source=$refund_due
refund_credit REFUND-LEGACY-MOVED-A 600 2024-01-04
refund_moved=$refund_credit_id
refund_credit REFUND-LEGACY-SOURCE-B 600 2024-01-05
refund_source_candidate=$refund_credit_id
sql "INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason) VALUES($refund_moved,$refund_source,$refund_source,40000,'2024-01-04','refund','Fictional legacy refund'),($refund_moved,$refund_source,$refund_source,40000,'2024-01-02','correct','Fictional legacy date correction')"
# The current date precedes the refund-event credit date, but the same
# refunded credit itself must still fail closed.
post 400 "/payment-receipts/$refund_moved?version=$(due_version "$refund_source")" ''
grep -Fq 'Reçu à établir manuellement' "$tmp/response"
refund_fixture Refund+legacy+destination
refund_destination=$refund_due
refund_credit REFUND-LEGACY-DEST-EARLY 100 2024-01-01
refund_dest_earlier=$refund_credit_id
refund_credit REFUND-LEGACY-DEST-LATE 100 2024-01-03
refund_dest_later=$refund_credit_id
sql "INSERT INTO payment_changes(payment_id,from_due,due_id,amount_cents,received_on,kind,reason) VALUES($refund_moved,$refund_source,$refund_destination,40000,'2024-01-02','transfer','Fictional legacy transfer')"
[[ $(sql "SELECT due_id||'|'||received_on FROM payment_state WHERE id=$refund_moved") == "$refund_destination|2024-01-02" ]]
post 400 "/payment-receipts/$refund_moved?version=$(due_version "$refund_destination")" ''
grep -Fq 'Reçu à établir manuellement' "$tmp/response"
post 400 "/payment-receipts/$refund_dest_later?version=$(due_version "$refund_destination")" ''
# Historical explicit refund association remains relevant to the old due.
post 400 "/payment-receipts/$refund_source_candidate?version=$(due_version "$refund_source")" ''
# A distinct earlier credit in the destination has an unaffected prefix.
post 303 "/payment-receipts/$refund_dest_earlier?version=$(due_version "$refund_destination")" ''
get 200 "/payment-receipts/$refund_dest_earlier"
[[ $(sql "SELECT count(*) FROM payment_receipts WHERE payment_id IN ($refund_moved,$refund_dest_later,$refund_source_candidate)") == 0 ]]

# A refund on any other due is irrelevant to a clean chronological prefix.
refund_fixture Refund+unrelated+fixture
refund_credit REFUND-UNRELATED-A 300 2024-01-03
post 303 "/payment-receipts/$refund_credit_id?version=$(due_version "$refund_due")" ''
get 200 "/payment-receipts/$refund_credit_id"
echo 'Refunded chronological prefixes require a manual partial receipt; earlier and unrelated credits, immutable archives, handovers and exact final receipts passed.'

# Ordinary stale property and profile forms must never restore an outdated
# owner on a newly confirmed due. All observed versions come from actual GETs.
owner_existing_max_due=$(sql 'SELECT coalesce(max(id),0) FROM rent_dues')
owner_existing_due_hash=$(sql "SELECT coalesce(md5(string_agg(to_jsonb(d)::text,',' ORDER BY id)),'') FROM rent_dues d WHERE id<=$owner_existing_max_due")
owner_existing_pdf_hash=$(sql "SELECT coalesce((SELECT md5(string_agg(md5(pdf),',' ORDER BY due_id)) FROM receipts),'')||coalesce((SELECT md5(string_agg(md5(pdf),',' ORDER BY payment_id)) FROM payment_receipts),'')")
profile_a=$(form_version /settings profile_version)
profile_b=$(form_version /settings profile_version)
[[ -n "$profile_a" && "$profile_a" == "$profile_b" ]]
profile_new='name=Corrected+Fictional+Owner&address=Corrected+Fictional+Address&receipt_city=Corrected+Fictional+City&phone=&email='
post 303 /settings "$profile_new&profile_version=$profile_b"
post 400 /settings "name=Stale+Fictional+Owner&address=Stale+Fictional+Address&receipt_city=Stale+Fictional+City&phone=123&email=&profile_version=$profile_a"
grep -Fq 'Les paramètres du bailleur ont changé' "$tmp/response"
grep -Fq 'value="Corrected Fictional Owner"' "$tmp/response"
assert_absent 'value="Stale Fictional Owner"' "$tmp/response"
assert_absent 'value="123"' "$tmp/response"
[[ $(sql "SELECT name||'|'||address||'|'||receipt_city FROM landlord") == 'Corrected Fictional Owner|Corrected Fictional Address|Corrected Fictional City' ]]
[[ $(sql 'SELECT phone FROM landlord') == '' ]]
# A current validation error retains the draft and revision, but an absent or
# malformed token cannot rebind the posted draft to the current revision.
profile_fresh=$(form_version /settings profile_version)
post 400 /settings "name=&address=Draft+address&phone=456&email=&receipt_city=Draft+city&profile_version=$profile_fresh"
grep -Fq 'value="Draft address"' "$tmp/response"
grep -Fq "name=\"profile_version\" value=\"$profile_fresh\"" "$tmp/response"
[[ $(request -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -d 'name=Ignored&address=Ignored&phone=&email=' "$base/settings") == 400 ]]
assert_absent 'value="Ignored"' "$tmp/response"
post 400 /settings 'name=Ignored&address=Ignored&phone=&email=&profile_version=1x'
assert_absent 'value="Ignored"' "$tmp/response"
post 422 /settings "name=Ignored&address=Ignored&phone=&email=&profile_version=$profile_a&profile_version=$profile_fresh"
assert_absent 'value="Ignored"' "$tmp/response"
post 400 /settings "$profile_new&profile_version=new"
# Same row: simultaneous submissions with an identical observation, one wins.
race 'SELECT singleton FROM landlord FOR UPDATE' /settings "$profile_new&profile_version=$profile_fresh" /settings "$profile_new&profile_version=$profile_fresh"
expect_race_pair '303,400'
profile_fresh=$(form_version /settings profile_version)
post 303 /settings "${profile_new/phone=/phone=456}&profile_version=$profile_fresh"
[[ $(sql 'SELECT phone FROM landlord') == 456 ]]
[[ $(sql "SELECT name||'|'||address||'|'||receipt_city FROM landlord") == 'Corrected Fictional Owner|Corrected Fictional Address|Corrected Fictional City' ]]

post 303 /properties 'id=0&label=Observed+ownership+fixture&address=Observed+street&kind=Studio&rooms=1&surface=30&ownership=personal&use_profile=true'
owner_prop=$(sql "SELECT id FROM properties WHERE label='Observed ownership fixture'")
property_a=$(form_version "/properties/$owner_prop/edit" property_version)
property_b=$(form_version "/properties/$owner_prop/edit" property_version)
[[ -n "$property_a" && "$property_a" == "$property_b" ]]
property_new="id=$owner_prop&label=Observed+ownership+fixture&address=Observed+street&kind=Studio&rooms=1&surface=30&ownership=sci&use_profile=false&landlord_name=Corrected+Fictional+SCI&landlord_address=Corrected+SCI+Office"
property_stale="id=$owner_prop&label=Stale+label&address=Observed+street&kind=Studio&rooms=1&surface=30&ownership=personal&use_profile=true"
post 303 /properties "$property_new&property_version=$property_b"
post 400 /properties "$property_stale&property_version=$property_a"
grep -Fq 'Ce bien a changé' "$tmp/response"
grep -Fq 'value="Corrected Fictional SCI"' "$tmp/response"
assert_absent 'value="Stale label"' "$tmp/response"
[[ $(sql "SELECT label||'|'||ownership||'|'||use_profile||'|'||landlord_name||'|'||landlord_address FROM properties WHERE id=$owner_prop") == 'Observed ownership fixture|sci|false|Corrected Fictional SCI|Corrected SCI Office' ]]
property_fresh=$(form_version "/properties/$owner_prop/edit" property_version)
post 400 /properties "${property_new/surface=30/surface=-1}&property_version=$property_fresh"
grep -Fq "name=\"property_version\" value=\"$property_fresh\"" "$tmp/response"
grep -Fq 'value="-1"' "$tmp/response"
[[ $(request -sS -o "$tmp/response" -w '%{http_code}' -H "Origin: $base" -d "$property_stale" "$base/properties") == 400 ]]
assert_absent 'value="Stale label"' "$tmp/response"
post 400 /properties "$property_stale&property_version=bad"
assert_absent 'value="Stale label"' "$tmp/response"
post 422 /properties "$property_stale&property_version=$property_a&property_version=$property_fresh"
assert_absent 'value="Stale label"' "$tmp/response"
race "SELECT id FROM properties WHERE id=$owner_prop FOR UPDATE" /properties "$property_new&property_version=$property_fresh" /properties "$property_new&property_version=$property_fresh"
expect_race_pair '303,400'
# An edit duplicate-confirmation screen carries the original edit observation.
post 303 /properties 'id=0&label=Duplicate+observed+target&address=Duplicate+observed+street&kind=Studio&rooms=1&surface=30&ownership=personal'
matching=$(sql "SELECT id FROM properties WHERE label='Duplicate observed target'")
property_duplicate="id=$owner_prop&label=Duplicate+observed+target&address=Duplicate+observed+street&kind=Studio&rooms=1&surface=30&ownership=sci&use_profile=false&landlord_name=Corrected+Fictional+SCI&landlord_address=Corrected+SCI+Office"
property_fresh=$(form_version "/properties/$owner_prop/edit" property_version)
post 409 /properties "$property_duplicate&property_version=$property_fresh"
grep -Fq "name=\"property_version\" value=\"$property_fresh\"" "$tmp/response"
grep -Fq "name=\"confirm_duplicate\" value=\"$matching\"" "$tmp/response"
post 303 /properties "${property_new/label=Observed+ownership+fixture/label=Fresh+label}&property_version=$property_fresh"
post 400 /properties "$property_duplicate&property_version=$property_fresh&confirm_duplicate=$matching"
grep -Fq 'value="Fresh label"' "$tmp/response"
assert_absent 'value="Duplicate observed target"' "$tmp/response"
property_fresh=$(form_version "/properties/$owner_prop/edit" property_version)
post 409 /properties "$property_duplicate&property_version=$property_fresh"
post 303 /properties "$property_duplicate&property_version=$property_fresh&confirm_duplicate=$matching"
[[ $(sql "SELECT ownership||'|'||landlord_name||'|'||landlord_address FROM properties WHERE id=$owner_prop") == 'sci|Corrected Fictional SCI|Corrected SCI Office' ]]
# New profile-linked creation still works after settings updates. Confirm a
# due beginning today on both properties, regardless of the calendar day.
post 303 /properties 'id=0&label=Observed+profile+fixture&address=Observed+profile+street&kind=Studio&rooms=1&surface=30&ownership=personal&use_profile=true'
profile_prop=$(sql "SELECT id FROM properties WHERE label='Observed profile fixture'")
owner_today=$(sql 'SELECT current_date')
owner_month_end=$(sql "SELECT (date_trunc('month',current_date)+interval '1 month - 1 day')::date")
for owner_fixture in "$owner_prop" "$profile_prop"; do
  post 303 /leases "id=0&property_id=$owner_fixture&tenant_name=Fictional+Owner+Guard+Tenant&tenant_email=&kind=empty&charge_type=provisions&due_day=1&deposit=0&rent=100&charges=0&start_on=$owner_today&end_on=$owner_month_end"
  owner_lease=$(sql "SELECT id FROM leases WHERE property_id=$owner_fixture")
  if [[ $(sql "SELECT count(*) FROM rent_dues WHERE lease_id=$owner_lease") == 0 ]]; then
    owner_lease_version=$(sql "SELECT xmin::text FROM leases WHERE id=$owner_lease")
    post 303 /partial "lease_id=$owner_lease&lease_revision=$owner_lease_version&start=$owner_today&end=$owner_month_end&due_on=$owner_today&rent=100&charges=0&charge_type=provisions"
  fi
  owner_due=$(sql "SELECT id FROM rent_dues WHERE lease_id=$owner_lease")
  if [[ "$owner_fixture" == "$owner_prop" ]]; then
    [[ $(sql "SELECT ownership||'|'||owner_name||'|'||owner_address||'|'||identity_confirmed FROM rent_dues WHERE id=$owner_due") == 'sci|Corrected Fictional SCI|Corrected SCI Office|true' ]]
  else
    [[ $(sql "SELECT ownership||'|'||owner_name||'|'||owner_address||'|'||identity_confirmed FROM rent_dues WHERE id=$owner_due") == 'personal|Corrected Fictional Owner|Corrected Fictional Address|true' ]]
  fi
done
[[ $(sql "SELECT coalesce(md5(string_agg(to_jsonb(d)::text,',' ORDER BY id)),'') FROM rent_dues d WHERE id<=$owner_existing_max_due") == "$owner_existing_due_hash" ]]
[[ $(sql "SELECT coalesce((SELECT md5(string_agg(md5(pdf),',' ORDER BY due_id)) FROM receipts),'')||coalesce((SELECT md5(string_agg(md5(pdf),',' ORDER BY payment_id)) FROM payment_receipts),'')") == "$owner_existing_pdf_hash" ]]
# The final loop left the profile-linked due in owner_due. The generated
# document must use its confirmed owner and the corrected current city.
post 303 /payments "due_id=$owner_due&amount=100&received_on=$owner_today&external_reference=OWNER-VERSION-FICTIVE"
# Cancel tracking after the archive insert to exercise transaction rollback.
app_container="${TEST_APP_CONTAINER:?Disposable application container required}"
[[ $(docker port "$app_container" 8080/tcp) == "${base#http://}" ]]
issue_route="/receipts/$owner_due?version=$(due_version "$owner_due")"
start_lock 'LOCK TABLE receipt_requests IN ACCESS EXCLUSIVE MODE'
post 500 "$issue_route" '' &
issue_pid=$!
blocked_insert="datname=current_database() AND wait_event_type='Lock' AND query LIKE 'INSERT INTO receipt_requests%'"
wait_for_sql 1 "SELECT count(*) FROM pg_stat_activity WHERE $blocked_insert"
[[ $(sql "SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE $blocked_insert") == t ]]
release_lock
wait "$issue_pid"
[[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$owner_due") == 0 ]]
[[ $(sql "SELECT count(*) FROM receipt_requests WHERE due_id=$owner_due") == 0 ]]

# SIGTERM must drain an issuance already queued on the due lock.
start_lock "SELECT id FROM rent_dues WHERE id=$owner_due FOR UPDATE"
post 303 "$issue_route" '' &
issue_pid=$!
wait_for_sql 1 "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock'"
docker stop --timeout 10 "$app_container" >/dev/null &
stop_pid=$!
for _ in {1..50}; do
  if ! request -fs "$base/livez" >/dev/null; then break; fi
  sleep 0.1
done
if request -fs "$base/livez" >/dev/null; then
  echo 'Application continued accepting requests after SIGTERM.' >&2
  exit 1
fi
release_lock
wait "$issue_pid"
wait "$stop_pid"
[[ $(docker inspect -f '{{.State.ExitCode}}' "$app_container") == 0 ]]
docker start "$app_container" >/dev/null
base="http://$(docker port "$app_container" 8080/tcp)"
[[ "$base" =~ ^http://127\.0\.0\.1:[0-9]+$ ]]
for _ in {1..60}; do
  if request -fs "$base/readyz" >/dev/null; then break; fi
  sleep 0.2
done
get 200 /readyz
get 200 "/receipts/$owner_due"
cp "$tmp/response" "$tmp/before-retry.pdf"
post 303 "$issue_route" ''
[[ $(sql "SELECT count(*) FROM receipts WHERE due_id=$owner_due") == 1 ]]
[[ $(sql "SELECT count(*) FROM payments WHERE due_id=$owner_due") == 1 ]]
[[ $(sql "SELECT delivered_on IS NULL FROM receipt_requests WHERE due_id=$owner_due") == t ]]
get 200 "/receipts/$owner_due"
cmp "$tmp/before-retry.pdf" "$tmp/response"
echo 'Cancelled issuance rolled back and graceful shutdown preserved one undelivered archive.'
pdftotext -layout "$tmp/response" "$tmp/owner-version.pdf.txt"
grep -Fq 'Corrected Fictional Owner' "$tmp/owner-version.pdf.txt"
grep -Fq 'Corrected Fictional City' "$tmp/owner-version.pdf.txt"
echo 'Observed property and settings versions, initial/row races, draft recovery, duplicate confirmation and new confirmed owners passed.'

# Surface a failed client even when an empty SQL result was expected.
printf '\\q\n' >&"$sql_in"
wait "$reader_pid"
reader_pid=''
