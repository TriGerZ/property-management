#!/usr/bin/env bash
# The standalone demo stack has no production volumes or connection settings.
set -euo pipefail
cd "$(dirname "$0")/.."
stack=(docker compose -p portfolio-demo -f compose.demo.yml)
test_mode=false
build=--build
if [[ ${1:-} == --no-build ]]; then
  build=--no-build
  shift
fi
if [[ ${1:-} == --test-project ]]; then
  [[ $# == 2 && "$2" =~ ^portfolio-demo-test-[0-9]+-[0-9]+$ && "$build" == --no-build ]] || exit 2
  : "${INTEGRATION_TEST_TOKEN:?Set a disposable test token}"
  stack=(docker compose -p "$2" -f compose.demo.yml -f compose.demo.test.yml)
  test_mode=true
  shift 2
fi
[[ $# == 0 ]] || { echo "Usage: $0 [--no-build]" >&2; exit 2; }
"${stack[@]}" up "$build" -d
base="http://$("${stack[@]}" port demo 8080)"
[[ "$base" =~ ^http://127\.0\.0\.1:[0-9]+$ ]]
for _ in {1..60}; do
  if curl --noproxy '*' -fs --max-time 2 "$base/readyz" >/dev/null; then break; fi
  sleep 1
done
curl --noproxy '*' -fsS --max-time 10 "$base/readyz" >/dev/null
if "$test_mode"; then
  marker=$(curl --noproxy '*' -fsS --max-time 10 -H "X-Integration-Test-Token: $INTEGRATION_TEST_TOKEN" "$base/integration-check")
  [[ "$marker" == property-management:disposable-empty || "$marker" == property-management:disposable-ready ]]
fi
ids=$("${stack[@]}" exec -T demo-db sh /opt/pm/as-owner.sh psql -X -qAt -U property_manager -d portfolio_demo -v ON_ERROR_STOP=1 < scripts/demo-data.sql)
while IFS='|' read -r kind id; do
  [[ -n "$id" ]] || continue
  [[ "$id" =~ ^[0-9]+$ ]] || exit 1
  case "$kind" in
    partial) route=payment-receipts ;;
    full) route=receipts ;;
    *) echo "Unexpected demo document kind: $kind" >&2; exit 1 ;;
  esac
  status=$(curl --noproxy '*' -fsS --max-time 30 -o /dev/null -w '%{http_code}' -H "Origin: $base" -d '' "$base/$route/$id")
  if [[ "$status" != 303 ]]; then
    echo "Expected HTTP 303 when issuing demo $kind document $id, got $status" >&2
    exit 1
  fi
  # Fictional historical archives intentionally illustrate unknown handover.
  # Only the just-issued demo archive IDs are considered; retain all declarations.
  case "$kind" in
    full) sql="DELETE FROM receipt_requests r USING rent_ledger l
          WHERE current_database()='portfolio_demo' AND r.due_id=$id AND l.id=r.due_id
          AND l.period_start<date_trunc('month',current_date) AND r.requested_on IS NULL
          AND r.delivered_on IS NULL AND NOT r.email_agreed" ;;
    partial) sql="DELETE FROM payment_receipt_deliveries d USING payment_receipt_ledger l
          WHERE current_database()='portfolio_demo' AND d.payment_id=$id AND l.payment_id=d.payment_id
          AND l.period_start<date_trunc('month',current_date) AND d.delivered_on IS NULL AND NOT d.email_agreed" ;;
  esac
  "${stack[@]}" exec -T demo-db sh /opt/pm/as-owner.sh psql -X -qAt -U property_manager -d portfolio_demo -v ON_ERROR_STOP=1 -c "$sql" </dev/null
done <<< "$ids"
echo "Demo ready at $base"
