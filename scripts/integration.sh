#!/usr/bin/env bash
# Each run owns its temporary PostgreSQL instance and a random loopback port.
set -euo pipefail
cd "$(dirname "$0")/.."
project="portfolio-test-$$-$RANDOM"
stack=(docker compose -p "$project" -f compose.demo.yml)
cleanup() {
  "${stack[@]}" down --remove-orphans --timeout 1
}
trap cleanup EXIT

export INTEGRATION_TEST_TOKEN
INTEGRATION_TEST_TOKEN=$(openssl rand -hex 32)
"${stack[@]}" build demo
container=$("${stack[@]}" run -d -e INTEGRATION_TEST_TOKEN -p 127.0.0.1::8080 demo)
port=$(docker port "$container" 8080/tcp)
"${stack[@]}" cp migrations demo-db:/tmp/migrations
"${stack[@]}" exec -T -w /tmp demo-db psql -v ON_ERROR_STOP=1 -U postgres -d portfolio_demo < tests/integration/upgrade.sql
export TEST_BASE_URL="http://$port" TEST_DB_NAME=portfolio_demo TEST_DB_USER=postgres TEST_APP_IMAGE=property-management:demo
export TEST_DB_CONTAINER
TEST_DB_CONTAINER=$("${stack[@]}" ps -q demo-db)
bash tests/integration/smoke.sh
bash tests/integration/charge-history.sh
bash tests/integration/backup-restore.sh
if [[ ${WITH_BROWSER:-0} == 1 ]]; then
  npm ci --prefix tests/integration/browser --ignore-scripts --no-audit --no-fund
  (cd tests/integration/browser && npx --no-install playwright install chromium)
  node tests/integration/browser/browser.mjs
else
  echo 'Browser tests skipped locally. Run WITH_BROWSER=1 bash scripts/integration.sh to enable them.'
fi
