#!/usr/bin/env bash
# Execute independent suites against a single locally built or loaded image.
set -euo pipefail
cd "$(dirname "$0")/.."
build=true
if [[ ${1:-} == --no-build ]]; then
  build=false
  shift
fi
suite=${1:-backend}
if [[ ${WITH_BROWSER:-0} == 1 && $# == 0 ]]; then
  suite=all
fi
case "$suite" in
  backend|browser|all) ;;
  *) echo "Usage: $0 [--no-build] [backend|browser|all]" >&2; exit 2 ;;
esac
[[ $# -le 1 ]] || exit 2
if "$build"; then
  docker build -t property-management:ci .
fi
docker image inspect property-management:ci >/dev/null
bash tests/integration/image-licenses.sh property-management:ci

# A separate temporary project and token for each suite, including local runs.
run_suite() (
  local selected="$1" project="portfolio-test-$$-$RANDOM"
  local stack=(docker compose -p "$project" -f compose.test.yml)
  trap 'status=$?
    if (( status != 0 )); then "${stack[@]}" logs >&2 || true; fi
    "${stack[@]}" down --remove-orphans --timeout 1' EXIT
  export INTEGRATION_TEST_TOKEN
  INTEGRATION_TEST_TOKEN=$(openssl rand -hex 32)
  if [[ ${GITHUB_ACTIONS:-} == true ]]; then echo "::add-mask::$INTEGRATION_TEST_TOKEN"; fi
  "${stack[@]}" up -d --wait --no-build test-db
  export TEST_DB_CONTAINER TEST_DB_NAME=property_management_test TEST_DB_USER=property_manager TEST_APP_IMAGE=property-management:ci
  TEST_DB_CONTAINER=$("${stack[@]}" ps -q test-db)
  # Run migration test against a separate rollback-only schema before app startup.
  if [[ "$selected" == backend ]]; then
    "${stack[@]}" cp migrations test-db:/tmp/migrations
    for _ in {1..40}; do
      if "${stack[@]}" exec -T test-db pg_isready -h 127.0.0.1 >/dev/null 2>&1; then break; fi
      sleep 1
    done
    "${stack[@]}" exec -T -w /tmp test-db sh /opt/pm/as-owner.sh psql -h 127.0.0.1 -v ON_ERROR_STOP=1 < tests/integration/upgrade.sql
  fi
  "${stack[@]}" up -d --wait --wait-timeout 90 --no-build app
  test "$(docker inspect --format '{{.State.Health.Status}}' "$("${stack[@]}" ps -q app)")" = healthy
  export TEST_BASE_URL
  TEST_BASE_URL="http://$("${stack[@]}" port app 8080)"
  [[ "$TEST_BASE_URL" =~ ^http://127\.0\.0\.1:[0-9]+$ ]]
  if [[ "$selected" == backend ]]; then
    echo '=== Backend HTTP and concurrent PostgreSQL operations ==='
    export TEST_APP_CONTAINER
    TEST_APP_CONTAINER=$("${stack[@]}" ps -q app)
    time bash tests/integration/smoke.sh
    # Restarting the app can change its ephemeral host port.
    TEST_BASE_URL="http://$("${stack[@]}" port app 8080)"
    app_logs=$(docker logs "$TEST_APP_CONTAINER" 2>&1)
    grep -Fq 'failure="database" sqlstate=57014' <<< "$app_logs"
    grep -Fq 'route=/receipts/{id} status=500' <<< "$app_logs"
    if grep -Fq 'sqlstate=23505' <<< "$app_logs"; then
      echo 'Unexpected unique-constraint error in the application log.' >&2
      exit 1
    fi
    echo '=== Historical charge snapshot ==='
    time bash tests/integration/charge-history.sh
    echo '=== Backup and restore ==='
    time bash tests/integration/backup-restore.sh
  else
    echo '=== Browser and accessibility ==='
    for _ in {1..60}; do
      if curl --noproxy '*' -fsS --max-time 2 "$TEST_BASE_URL/readyz" >/dev/null 2>&1; then break; fi
      sleep 1
    done
    node tests/integration/browser/browser.mjs
  fi
)
if [[ "$suite" == backend || "$suite" == all ]]; then
  bash tests/integration/startup-config.sh property-management:ci
  run_suite backend
fi
if [[ "$suite" == browser || "$suite" == all ]]; then
  if [[ ${GITHUB_ACTIONS:-} != true ]]; then
    npm ci --prefix tests/integration/browser --ignore-scripts --no-audit --no-fund
    (cd tests/integration/browser && npx --no-install playwright install --only-shell chromium webkit)
  fi
  # Independent Compose projects use separate databases and ephemeral ports.
  # Wait for both cleanups and propagate a failure from either suite.
  run_suite browser &
  browser_pid=$!
  bash tests/integration/demo-lifecycle.sh &
  demo_pid=$!
  status=0
  wait "$browser_pid" || status=$?
  wait "$demo_pid" || status=$?
  exit "$status"
else
  echo 'Browser tests skipped locally. Run WITH_BROWSER=1 bash scripts/integration.sh to enable them.'
fi
