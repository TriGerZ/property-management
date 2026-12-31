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
"${stack[@]}" build demo
container=$("${stack[@]}" run -d -p 127.0.0.1::8080 demo)
port=$(docker port "$container" 8080/tcp)
"${stack[@]}" cp migrations demo-db:/tmp/migrations
"${stack[@]}" exec -T -w /tmp demo-db psql -v ON_ERROR_STOP=1 -U postgres -d portfolio_demo < tests/integration/upgrade.sql
TEST_BASE_URL="http://$port" bash tests/integration/smoke.sh
