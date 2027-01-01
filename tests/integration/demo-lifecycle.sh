#!/usr/bin/env bash
# Verify relaunch only on our own temporary demo project; preserve the user's demo.
set -euo pipefail
cd "$(dirname "$0")/../.."
project="portfolio-demo-test-$$-$RANDOM"
stack=(docker compose -p "$project" -f compose.demo.yml -f compose.demo.test.yml)
cleanup() {
  local status=$?
  if (( status != 0 )); then "${stack[@]}" logs >&2 || true; fi
  "${stack[@]}" down --remove-orphans --timeout 1
}
trap cleanup EXIT
export INTEGRATION_TEST_TOKEN
INTEGRATION_TEST_TOKEN=$(openssl rand -hex 32)
if [[ ${GITHUB_ACTIONS:-} == true ]]; then echo "::add-mask::$INTEGRATION_TEST_TOKEN"; fi
bash scripts/demo.sh --no-build --test-project "$project"
export TEST_BASE_URL TEST_DB_CONTAINER TEST_DB_NAME=portfolio_demo TEST_DB_USER=property_manager
TEST_BASE_URL="http://$("${stack[@]}" port demo 8080)"
TEST_DB_CONTAINER=$("${stack[@]}" ps -q demo-db)
bash tests/integration/demo.sh
fingerprint() {
  "${stack[@]}" exec -T demo-db sh /opt/pm/as-owner.sh psql -X -qAt -U property_manager -d portfolio_demo -v ON_ERROR_STOP=1 \
    -c "SELECT (SELECT md5(string_agg(md5(pdf),',' ORDER BY due_id)) FROM receipts) || (SELECT md5(string_agg(md5(pdf),',' ORDER BY payment_id)) FROM payment_receipts)"
}
before=$(fingerprint)
# Exercise editing only after the guarded demo test confirmed its fictional fixture.
[[ "$(curl --noproxy '*' -fsS --max-time 10 -H "X-Integration-Test-Token: $INTEGRATION_TEST_TOKEN" "$TEST_BASE_URL/integration-check")" == property-management:disposable-ready ]]
profile_version=$(curl --noproxy '*' -fsS --max-time 30 "$TEST_BASE_URL/settings" | sed -n 's/.*name="profile_version" value="\([^"]*\)".*/\1/p')
[[ -n "$profile_version" ]]
test "$(curl --noproxy '*' -fsS --max-time 30 -o /dev/null -w '%{http_code}' -H "Origin: $TEST_BASE_URL" \
  -d "name=Lou+Fable&address=1+place+Imaginaire&email=demo-edited@example.invalid&phone=&receipt_city=Ville-Rêve&profile_version=$profile_version" \
  "$TEST_BASE_URL/settings")" = 303
bash scripts/demo.sh --no-build --test-project "$project"
bash tests/integration/demo.sh
test "$before" = "$(fingerprint)"
test "$("${stack[@]}" exec -T demo-db sh /opt/pm/as-owner.sh psql -X -qAt -U property_manager -d portfolio_demo \
  -c "SELECT email FROM landlord")" = demo-edited@example.invalid
echo 'Demo relaunch preserved user edits and archived PDFs.'
